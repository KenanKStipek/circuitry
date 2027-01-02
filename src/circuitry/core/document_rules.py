"""The ``rules:`` of a document (#1318): mistakes in them, a step that isn't there or a
``when`` that is no condition on ``value``, and whether they hold in every run
(``circuitry.rules`` proves that).

A name stands for every step of that name, also in the documents that this one
uses; a path (``leaving.pay``) for one. Steps of an ``if`` or a loop without a
name are part of what is around it, as in the state, and a loop's passes aren't
named. Where a model writes the plan, or a document is only known while it
runs, any name can come up: nothing is said about one there.
"""

from __future__ import annotations

import hashlib
import json
import logging
import re
import threading
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..allowlist_gate import ALLOWLISTS_KEY
from ..capability_gate import CAPABILITY_CEILING_KEY
from .document_check import only_close_name
from .document_text import Document, DocumentText, document_bytes, document_suffix
from .finding import Finding, Replace, in_step

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry
    from .dynamic import DynamicDefinition

__all__ = ["ProvenRules", "RuleProblem", "broken_rules", "prove_rules", "rule_errors"]

logger = logging.getLogger(__name__)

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
    from ..cli.library_sources import LibrarySourceError
    from .cycle_check import _start
    from .library_ref import build_registry

    try:
        registry = registry or build_registry(runtime)
    except LibrarySourceError:
        pass  # Where it matters, another check says it.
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
            rest = path.removeprefix("prime.")
            hint = ""
            if rest != path and (steps.has(rest) if "." in rest else steps.has_name(rest)):
                meant, hint = rest, ": a path begins without 'prime.'"
            hint += f" — did you mean {meant!r}?" if meant is not None else ""
            errors.append(
                Finding(
                    f"rules[{index}].{key}: there is no step {path!r}{hint}",
                    "unknown-step",
                    f"rules[{index}].{key}",
                    fix=Replace(meant) if meant is not None else None,
                )
            )
        if "when" in rule:
            errors.extend(_when_errors(rule, f"rules[{index}].when"))
    return errors


#: The value of a step, as an ``if`` reads it.
_VALUE_IN_STATE = re.compile(r"\bstate\.prime\.(?:[A-Za-z0-9_]+\.)+?value\b")


def _when_errors(rule: Mapping[str, Any], place: str) -> list[str]:
    from .cel_eval import free_identifiers, validate_cel_syntax
    from .problems import finding_of
    from .state_ns import _TYPE_NAMES

    def others(expr: str) -> list[str]:
        return [name for name in free_identifiers(expr) if name not in {"value", *_TYPE_NAMES}]

    expr = rule["when"]
    try:
        with in_step(place):
            validate_cel_syntax(expr, effect_path=place.removesuffix(".when"), label="when CEL expression")
    except ValueError as exc:
        return [finding_of(exc)]
    unknown = others(expr)
    if not unknown:
        return []
    sentence = (
        f"{place}: it sees only 'value', the last result of {rule.get('only_after')!r}, and no "
        f"{unknown[0]!r}"
    )
    meant = _VALUE_IN_STATE.sub("value", expr)
    fix = Replace(meant) if not others(meant) else None
    if fix is not None:
        sentence += f': write "{meant}"'
    return [Finding(sentence, "unknown-state-path", place, fix=fix)]


@dataclass(frozen=True)
class RuleProblem:
    """A rule that a run can break, or that can't be decided before one."""

    sentence: str
    code: str
    place: str
    line: int | None
    #: How a run breaks it: each step, and what happens there.
    way: tuple[tuple[str, str], ...] = ()

    def finding(self, label: str, code: str | None = None, place: str | None = None) -> Finding:
        """As a sentence about the file *label*."""
        where = self.place
        if label:
            where = f"{label}:{self.line}" if self.line is not None else f"{label}: {where}"
        return Finding(
            f"{where}: {self.sentence}",
            code or self.code,
            self.place if place is None else place,
            way=self.way,
        )


@dataclass(frozen=True)
class ProvenRules:
    """What is so of the rules of a document, in every run of it."""

    broken: list[RuleProblem]
    undecided: list[RuleProblem]
    #: In the order of the document: each rule as a sentence, its line, and what is so.
    rules: list[dict[str, Any]]


def prove_rules(
    orch: Mapping[str, Any],
    root: DynamicDefinition,
    *,
    root_path: Document | None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    registry: LibraryRegistry | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> ProvenRules:
    """Goes through every way that *root*, which is *orch* compiled, leaves open.
    :func:`rule_errors` has found nothing in it."""
    from ..rules import proof
    from ..rules.proof import BROKEN, HOLDS, UNDECIDED, Verdict
    from .problems import lines_at
    from .rules_outline import document_outline, rule_of

    proven = ProvenRules([], [], [])
    rules = orch.get("rules")
    if not rules:
        return proven
    try:
        outline, made = document_outline(
            root, rules, root_path=root_path, interface=orch.get("interface"), runtime=runtime,
            came_in=came_in, registry=registry, file_cache=file_cache,
        )  # fmt: skip
        verdicts = proof.prove(outline, made)
    except Exception as problem:
        # That is a mistake in the proof, and none in the document: it can run.
        logger.debug("the proof of the rules has failed", exc_info=True)
        why = f"the check itself has failed, which is no mistake of yours: {type(problem).__name__}: {problem}"
        verdicts = [Verdict(rule_of(rule), UNDECIDED, reason=why) for rule in rules]
    places = [f"rules[{index}]" for index in range(len(verdicts))]
    at: list[int | None] = [None for _ in places]
    if root_path is not None:
        text = document_bytes(root_path, file_cache).decode("utf-8")
        at = lines_at(text, document_suffix(root_path), places)
    for verdict, place, line in zip(verdicts, places, at, strict=True):
        says = {"rule": str(verdict.rule), "line": line, "result": verdict.result}
        if verdict.result == HOLDS:
            says["unless_stopped"] = verdict.unless_stopped
        proven.rules.append(says)
        if verdict.result == BROKEN:
            way = tuple((step, what) for step, what in verdict.way)
            sentence = "\n".join([f"this rule can be broken: {verdict.rule}", *_as_lines(way)])
            proven.broken.append(RuleProblem(sentence, "broken-rule", place, line, way))
        elif verdict.result != HOLDS:
            sentence = f"this rule can't be proven: {verdict.rule} ({verdict.reason})"
            way = tuple((step, what) for step, what in verdict.way)
            if way:
                sentence = "\n".join([f"{sentence}:", *_as_lines(way)])
            proven.undecided.append(RuleProblem(sentence, "undecided-rule", place, line, way))
    return proven


def inline_in(folder: Path | None) -> DocumentText | None:
    """For ``root_path``: an ``inline:`` document, whose paths lead from *folder*. It has no
    file, so its rules are named by their place, without a line."""
    if folder is None:
        return None
    nowhere = folder / "inline.yml"
    return DocumentText(b"", read_from=nowhere, stands_for=nowhere)


def _as_lines(way: tuple[tuple[str, str], ...]) -> list[str]:
    width = max(len(step) for step, _ in way)
    return [f"    {step:{width}}  {what}" for step, what in way]


#: The settings of a run that the proof goes by.
_SETTINGS = (
    "complexity", "default_prompt_retries", "library", ALLOWLISTS_KEY, CAPABILITY_CEILING_KEY,
)  # fmt: skip
#: What :func:`broken_rules` has found, by document, with the files that it has read. Steps
#: that run at the same time share it.
_FOUND: dict[tuple[str, ...], tuple[dict[Path, bytes], list[str]]] = {}
_FOUND_LOCK = threading.Lock()


def broken_rules(
    orch: Mapping[str, Any],
    *,
    root_path: Path | None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    folder: Path | None = None,
) -> list[str]:
    """What is wrong with the rules of a document that a run comes to: one that a
    ``use`` step runs, or that a model has written. It is the same until one of the
    files changes. *folder*: where the paths of one without a file lead from."""
    if not orch.get("rules"):
        return []
    from ..cli.library_sources import child_confinement_root
    from .compiler import compile_orchestration

    def digest(file: Path) -> bytes:
        try:
            return hashlib.sha256(file.read_bytes()).digest()
        except OSError:
            return b""

    settings = {key: value for key, value in (runtime or {}).items() if key in _SETTINGS}
    whole = json.dumps([orch, settings], sort_keys=True, default=str)
    key = (hashlib.sha256(whole.encode()).hexdigest(), *map(str, (root_path, came_in, folder)))
    with _FOUND_LOCK:
        known = _FOUND.get(key)
    if known is not None and all(digest(file) == was for file, was in known[0].items()):
        return known[1]
    read: dict[Path, bytes] = {}
    where: dict[str, Any] = {
        "root_path": inline_in(folder) if root_path is None else root_path,
        "runtime": runtime, "came_in": came_in, "file_cache": read,
    }  # fmt: skip
    found = rule_errors(orch, **where)
    if not found:
        folder = root_path.parent if root_path is not None else None
        try:
            project = folder and child_confinement_root(folder, runtime=runtime, came_in=came_in)
            root = compile_orchestration(
                orch=dict(orch), document_dir=folder, confinement_root=project, trusted=True,
                file_cache=read,
            )  # fmt: skip
        except Exception:
            return []  # It can't run, and the run says why.
        label = root_path.name if root_path is not None else ""
        found = [each.finding(label) for each in prove_rules(orch, root, **where).broken]
    files = {file: digest(file) for file in read}
    with _FOUND_LOCK:
        while len(_FOUND) >= 64:
            _FOUND.pop(next(iter(_FOUND)))
        _FOUND[key] = (files, found)
    return found


class _Reader:
    def __init__(
        self,
        runtime: dict[str, Any] | None,
        registry: LibraryRegistry | None,
        file_cache: dict[Path, bytes] | None,
    ) -> None:
        self.runtime, self.registry, self.file_cache = runtime, registry, file_cache
        #: A document that several steps use is read once.
        self.read: dict[Path, dict[str, Any] | None] = {}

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
            if found.path not in self.read:
                self.read[found.path] = load_orch(found.named, file_cache=self.file_cache)
            child = self.read[found.path]
            if not child:
                break
            return self.document(
                child, found.path.parent, found.came_in, (*around, found.path)
            )
        # What can't be found or read is another check's to say.
        return _Steps(is_open=True)
