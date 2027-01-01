"""Mistakes in the ``rules:`` of a document (#1318): a step that isn't there, and
a ``when`` that is no condition on ``value``.

A name stands for every step of that name, also in the documents that this one
uses; a path (``leaving.pay``) for one. Steps of an ``if`` or a loop without a
name are part of what is around it, as in the state, and a loop's passes aren't
named. Where a model writes the plan, or a document is only known while it
runs, any name can come up: nothing is said about one there.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

from .document_check import only_close_name
from .document_text import Document
from .finding import Finding, Replace, in_step

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry

__all__ = ["rule_errors"]

#: The keys of a rule that name a step.
_STEP_KEYS = ("step", "only_after", "always_after")


@dataclass
class _Steps:
    """What is inside a step, or a document: the steps by their names."""

    inside: dict[str, _Steps] = field(default_factory=dict)
    #: It can have steps that nobody knows before a run.
    is_open: bool = False

    def paths(self, before: str = "") -> set[str]:
        found = set()
        for name, steps in self.inside.items():
            found |= {before + name, *steps.paths(f"{before}{name}.")}
        return found

    def has(self, path: str) -> bool:
        """Whether *path* leads to a step, or into what nobody knows yet."""
        steps = self
        for name in path.split("."):
            if steps.is_open and name not in steps.inside:
                return True
            if name not in steps.inside:
                return False
            steps = steps.inside[name]
        return True

    def has_name(self, name: str) -> bool:
        return (
            self.is_open
            or name in self.inside
            or any(steps.has_name(name) for steps in self.inside.values())
        )


def rule_errors(
    orch: Mapping[str, Any],
    *,
    root_path: Document | None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    registry: LibraryRegistry | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[str]:
    """One for each step that a rule of *orch* names and that is nowhere, and for
    each ``when`` that can't be read. The schema has been checked."""
    rules = orch.get("rules")
    if not rules:
        return []
    from .cycle_check import _start
    from .library_ref import build_registry

    registry = registry or build_registry(runtime)
    folder, came_in = _start(root_path, came_in, registry=registry, runtime=runtime)
    steps = _Reader(runtime, registry, file_cache).document(orch, folder, came_in, ())
    paths = steps.paths()
    names = {path.rpartition(".")[2] for path in paths}
    errors: list[str] = []
    for index, rule in enumerate(rules):
        for key in _STEP_KEYS:
            path = rule.get(key)
            if path is None or (steps.has(path) if "." in path else steps.has_name(path)):
                continue
            meant = only_close_name(path, paths if "." in path else names)
            hint = f" — did you mean {meant!r}?" if meant is not None else ""
            errors.append(
                Finding(
                    f"rules[{index}].{key}: there is no step {path!r}{hint}",
                    "unknown-step",
                    f"rules[{index}].{key}",
                    fix=Replace(meant) if meant is not None else None,
                )
            )
        if "when" in rule:
            errors.extend(_when_errors(rule["when"], f"rules[{index}]"))
    return errors


def _when_errors(expr: str, place: str) -> list[str]:
    from .cel_eval import validate_cel_syntax
    from .problems import finding_of
    from .state_ns import validate_cel_expr

    try:
        with in_step(f"{place}.when"):
            validate_cel_expr(expr, effect_path=place, roots=frozenset({"value"}))
            validate_cel_syntax(expr, effect_path=place, label="when CEL expression")
    except ValueError as exc:
        return [finding_of(exc)]
    return []


class _Reader:
    def __init__(
        self,
        runtime: dict[str, Any] | None,
        registry: LibraryRegistry | None,
        file_cache: dict[Path, bytes] | None,
    ) -> None:
        self.runtime, self.registry, self.file_cache = runtime, registry, file_cache

    def document(
        self,
        orch: Mapping[str, Any],
        folder: Path | None,
        came_in: Path | None,
        around: tuple[Path, ...],
    ) -> _Steps:
        steps = _Steps()
        self._add(orch.get("effects") or orch.get("steps"), steps, folder, came_in, around)
        self._add(orch.get("finally"), steps, folder, came_in, around)
        return steps

    def _add(
        self,
        effects: Any,
        to: _Steps,
        folder: Path | None,
        came_in: Path | None,
        around: tuple[Path, ...],
    ) -> None:
        for effect in effects if isinstance(effects, list) else ():
            if not isinstance(effect, Mapping):
                continue
            name = effect.get("name")
            here = to.inside.setdefault(name, _Steps()) if isinstance(name, str) else to
            kind = str(effect.get("type") or "").strip().lower()
            if kind == "reflector":
                here.is_open = True
            elif kind == "use":
                child = self._used(effect, folder, came_in, around)
                here.is_open = here.is_open or child.is_open
                here.inside.update(child.inside)
            for key in ("effects", "then", "else", "body", "finally"):
                inner = effect.get(key)
                if key == "effects":
                    inner = inner or effect.get("steps")
                self._add(inner, here, folder, came_in, around)

    def _used(
        self,
        effect: Mapping[str, Any],
        folder: Path | None,
        came_in: Path | None,
        around: tuple[Path, ...],
    ) -> _Steps:
        from .cycle_check import _parse_inline, follow_use, load_orch

        inline = effect.get("inline")
        if isinstance(inline, str):
            # What a tag puts in can be a step, or the end of a quoted text.
            child = None if "{{" in inline else _parse_inline(inline)
            if child is None:
                return _Steps(is_open=True)
            return self.document(child, folder, came_in, around)
        for kind in ("ref", "path", "orchestration"):
            value = effect.get(kind)
            if not isinstance(value, str) or not value.strip():
                continue
            found = follow_use(
                kind, value.strip(), parent_dir=folder, came_in=came_in,
                registry=self.registry, runtime=self.runtime,
            )  # fmt: skip
            if found is None or found.outside or found.path in around:
                break
            child = load_orch(found.named, file_cache=self.file_cache)
            if not child:
                break
            return self.document(
                child, found.path.parent, found.came_in, (*around, found.path)
            )
        # What can't be found or read is another check's to say.
        return _Steps(is_open=True)
