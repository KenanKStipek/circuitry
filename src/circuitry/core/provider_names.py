"""The tools and adapters that a document names, each with its place, and those
names that nothing has (#1086, #1110)."""

from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping
from typing import Any, NamedTuple

from ..generated_doc import _best_effort_yaml, _normalize_name
from .document_check import only_close_name
from .finding import Finding, Replace, Rewrite

#: Tools that are another one now, with a ``kind``. The old name goes on working.
TOOLS_OF_A_KIND = {"postgres": ("sql", "postgres")}


class PlacedEffect(NamedTuple):
    effect: dict[str, Any]
    #: As the sentences spell it: ``effects[0].then[1]``.
    place: str
    #: The names on the way to it: ``prime.checks.lint``.
    named_path: str
    #: The place of the `use` step whose ``inline:`` text it is in, where
    #: *place* begins anew.
    inline_in: str | None
    #: An ``on_error``, its own or one around it, lets the run go on without it.
    is_absorbed: bool = False


def absorbs_its_failure(effect: Mapping[str, Any]) -> bool:
    """Whether the run goes on when *effect*, or a step in it, fails."""
    from .cycle_check import _ABSORBING_ON_ERROR

    kind = _normalize_name(effect.get("type")) or ""
    absorbing = ("skip", "continue") if kind == "tool" else _ABSORBING_ON_ERROR.get(kind, ())
    return str(effect.get("on_error") or "fail").strip().lower() in absorbing


def placed_effects(document: Any) -> Iterator[PlacedEffect]:
    """Every step of *document*, and of the text of an ``inline:`` as far as
    that can be read before its tags are filled in."""

    def walk(
        holder: Any, place: str, named_path: str, inline_in: str | None, is_absorbed: bool
    ) -> Iterator[PlacedEffect]:
        if not isinstance(holder, dict):
            return
        lists = {"effects": holder.get("effects") or holder.get("steps")}
        for key in ("body", "then", "else", "finally"):
            lists[key] = holder.get(key)
        for key, effects in lists.items():
            for index, effect in enumerate(effects if isinstance(effects, list) else ()):
                if not isinstance(effect, dict):
                    continue
                at = f"{place}.{key}[{index}]".removeprefix(".")
                name = effect.get("name")
                own = f"{named_path}.{name}" if isinstance(name, str) and name else named_path
                absorbs = is_absorbed or absorbs_its_failure(effect)
                yield PlacedEffect(effect, at, own, inline_in, absorbs)
                inline = effect.get("inline")
                if _normalize_name(effect.get("type")) == "use" and isinstance(inline, str):
                    yield from walk(_best_effort_yaml(inline), "", own, inline_in or at, absorbs)
                else:
                    yield from walk(effect, at, own, inline_in, absorbs)

    yield from walk(document, "", "prime", None, False)


def _unknown_tools(document: Any) -> Iterator[tuple[PlacedEffect, str]]:
    from ..plugins.factory import PLUGIN_REGISTRY

    for placed in placed_effects(document):
        effect = placed.effect
        is_tool = _normalize_name(effect.get("type")) == "tool"
        provider = _normalize_name(effect.get("provider")) if is_tool else None
        # One that is written as a template is known only when its step runs.
        if provider and provider not in PLUGIN_REGISTRY and "{{" not in provider:
            yield placed, provider


def unknown_tool_errors(document: Any) -> list[str]:
    """One sentence for each step that names a tool which doesn't exist
    (#1096): what the step would fail with."""
    from ..plugins.factory import unknown_plugin_message

    return [
        f"{placed.named_path}: {unknown_plugin_message(provider)}"
        for placed, provider in _unknown_tools(document)
    ]


def unknown_tool_findings(document: Any) -> list[str]:
    """The same with the step's place, for a check (#1110)."""
    from ..plugins.factory import PLUGIN_REGISTRY, unknown_plugin_message

    found: list[str] = []
    for placed, provider in _unknown_tools(document):
        sentence = f"{placed.place}: {unknown_plugin_message(provider)}"
        if placed.inline_in is not None:
            sentence = f"{placed.inline_in}.inline: {sentence}"
            found.append(Finding(sentence, "unknown-tool", placed.inline_in, key="inline"))
            continue
        meant = only_close_name(provider, PLUGIN_REGISTRY)
        fix = Replace(meant) if meant is not None else None
        found.append(Finding(sentence, "unknown-tool", f"{placed.place}.provider", fix=fix))
    return found


def old_tool_names(
    document: Any, *, is_left_out: Callable[[PlacedEffect], bool] = lambda _: False
) -> list[Finding]:
    """What a run says of each tool in *document* that has another name now: one
    sentence, however many steps use it. (A check says it of each step:
    ``core.lint``.)"""
    steps: dict[str, list[PlacedEffect]] = {}
    for placed in placed_effects(document):
        is_tool = _normalize_name(placed.effect.get("type")) == "tool"
        name = _normalize_name(placed.effect.get("provider")) if is_tool else None
        if name in TOOLS_OF_A_KIND and not is_left_out(placed):
            steps.setdefault(name, []).append(placed)
    found = []
    for name, used_by in steps.items():
        tool, kind = TOOLS_OF_A_KIND[name]
        names = ", ".join(placed.named_path.removeprefix("prime.") for placed in used_by)
        sentence = (
            f"the tool '{name}' is an old name (steps: {names}). Write 'provider: {tool}', and "
            f"'kind: {kind}' in its params. The old name goes on working."
        )
        found.append(Finding(sentence, "deprecated", used_by[0].inline_in or used_by[0].place))
    return found


def misspelled_adapters(
    document: Any, runtime: Mapping[str, Any] | None
) -> list[tuple[str, Finding]]:
    """Each place where *document* names an adapter that doesn't exist and is a
    slip away from one that does, or from an alias of *runtime*: the name and
    what to say. A name that is close to none may be an alias of another
    configuration (#1086)."""
    from ..adapters.factory import ADAPTER_REGISTRY, alias_names

    if not isinstance(document, dict):
        return []
    known = {*ADAPTER_REGISTRY, *alias_names(dict(runtime or {}))}
    found: list[tuple[str, Finding]] = []

    def look_at(token: Any, place: str, *, has_model: bool = True) -> None:
        if not isinstance(token, str) or "{{" in token:
            return
        written = token.split(":", 1)[0] if has_model else token
        name = written.strip()
        if not name or name.lower() in known:
            return
        meant = only_close_name(name, known)
        if meant is None:
            return
        start = len(written) - len(written.lstrip())
        fix = Rewrite(start, start + len(name), meant)
        sentence = f"{place}: there is no adapter {name.lower()!r} — did you mean {meant!r}?"
        found.append((name.lower(), Finding(sentence, "invalid-value", place, fix=fix)))

    look_at(document.get("adapter"), "adapter", has_model=False)
    for placed in placed_effects(document):
        effect = placed.effect
        if placed.inline_in is not None or _normalize_name(effect.get("type")) != "prompt":
            continue
        look_at(effect.get("provider"), f"{placed.place}.provider")
        fallbacks = effect.get("provider_fallbacks")
        for index, token in enumerate(fallbacks if isinstance(fallbacks, list) else ()):
            look_at(token, f"{placed.place}.provider_fallbacks[{index}]")
    return found
