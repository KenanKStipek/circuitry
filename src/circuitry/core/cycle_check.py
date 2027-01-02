"""Static cycle detection for `use` references in orchestration graphs.

Walks `ref:` and `path:` references at validate time, building an adjacency
map and detecting cycles via DFS with three-color marking. Inline-mode subs
are excluded — their content renders at runtime, so the static graph cannot
see them.

Every walk here starts in the document's own folder, links followed, as a run
does, and finds what each `use` leads to with :func:`follow_use`.

`ref:` edges resolve through the library registry, so the graph crosses
sources: a folder orchestration referencing a github entry is followed into
that source's SHA-pinned cache path, and a cycle that closes through a remote
source is caught before anything runs.

`iter_use_children` walks the same graph for callers that need every child
document rather than a cycle — the allowlist check in `cof check`, and what
consent for a library's document covers.
`iter_use_path_children` walks only the `path:`/`orchestration:` subset —
the secrets-listing check in `cof check` (#611), since a `ref:` or `inline:`
child is always limited and so never resolves the root's own secrets.
"""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

import yaml  # type: ignore[import-untyped]

from .document_text import Document, DocumentText, place_of
from .prompt_files import document_folder, document_path, leads_into, read_file_cached
from .yaml_load import read_yaml

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry
    from .document_rules import RuleProblem


class CycleDetected(ValueError):
    """Raised when a use-reference cycle is found at validate time."""


def _walk_effects(effects: Any) -> list[dict[str, Any]]:
    """Yield every effect dict found anywhere in a recursive effects tree."""
    out: list[dict[str, Any]] = []
    if not isinstance(effects, list):
        return out
    for effect in effects:
        if not isinstance(effect, dict):
            continue
        out.append(effect)
        for children in _child_lists(effect):
            out.extend(_walk_effects(children))
    return out


def _child_lists(effect: dict[str, Any]) -> list[Any]:
    """Every list of child effects that *effect*, of any type, holds.
    ``steps`` is what the compiler runs where ``effects`` is missing.
    ``finally`` is only legal on a dynamic (and the document root, handled by
    each caller), but a use effect living in one is a real edge in the static
    use-graph."""
    children = [effect.get("effects") or effect.get("steps")]
    return [*children, *(effect.get(key) for key in ("then", "else", "body", "finally"))]


def _use_effects(orch: dict[str, Any]) -> list[dict[str, Any]]:
    effects = orch.get("effects") or orch.get("steps") or []
    return [
        effect
        for effect in [*_walk_effects(effects), *_walk_effects(orch.get("finally"))]
        if (effect.get("type") or "").strip().lower() == "use"
    ]


def _text_in(effect: dict[str, Any], field: str) -> str:
    """The text of *field*, or none of it."""
    value = effect.get(field)
    return value.strip() if isinstance(value, str) else ""


def collect_use_refs(orch: dict[str, Any]) -> list[tuple[str, str]]:
    """Return a list of (kind, value) for every `use` effect referencing a file/library entry.

    Skips inline-mode uses. Kind is the field that names it: 'ref', 'path' or
    the deprecated 'orchestration', which is a file or else a library entry.
    """
    out: list[tuple[str, str]] = []
    for effect in _use_effects(orch):
        for kind in ("ref", "path", "orchestration"):
            if value := _text_in(effect, kind):
                out.append((kind, value))
                break
    return out


class Followed(NamedTuple):
    """Where one ``use`` effect leads."""

    #: Links followed.
    path: Path
    #: The same as a run opens it, by its own name when it is a link: the
    #: suffix says what format it is in.
    named: Path
    #: The folder that document came in when it is a library's
    #: (``cli.library_sources.library_root``); None for the user's own.
    came_in: Path | None
    #: Whether it is a library entry, a document with a consent of its own,
    #: rather than a file that the document naming it brings along.
    is_entry: bool
    #: Whether a library's document gets at one of the user's files here: by a
    #: path out of the folder it came in, or an entry that is a link out of
    #: its library.
    outside: bool


def follow_use(
    kind: str,
    value: str,
    *,
    parent_dir: Path | None,
    came_in: Path | None,
    registry: LibraryRegistry | None,
    runtime: dict[str, Any] | None,
) -> Followed | None:
    """Where the *value* of a `ref:`, a `path:` or an `orchestration:` leads
    (*kind*), or None if nowhere, and what kind of document is there: the
    distinction ``core.use.UseRuntime._is_library_child`` makes at run time.
    What a template in a library's document will name isn't known before it runs,
    and what is there by the name of its text is no answer.

    `ref:` goes through the library registry (cross-source, cache paths
    included); `path:` keeps its filesystem-first chain, the one the run
    itself uses (`core.use.resolve_use_file`, shared here so this walk
    can't drift from it), with a library lookup as the final fallback,
    which only the legacy `orchestration:` field has in a run. An unfetched
    remote source leads nowhere here — a missing cache is preflight's error to
    raise, not a cycle. *came_in* is that of the document naming it. Without a
    *registry*, only the files that a library's document brings along by their
    path."""
    from ..cli.library_sources import library_root
    from .library_ref import LibraryRefError, resolve_ref
    from .use import resolve_use_file

    if came_in is not None and "{{" in value:
        return None
    on_disk = None
    if kind != "ref":
        on_disk = resolve_use_file(kind, value, document_dir=parent_dir, came_in=came_in)
    if on_disk is not None and (
        came_in is not None or registry is None or not registry.is_cache_path(on_disk)
    ):
        outside = came_in is not None and not leads_into(on_disk, came_in)
        return Followed(
            document_path(on_disk), on_disk.absolute(), came_in, is_entry=False, outside=outside
        )
    if registry is None:
        return None
    named, outside = on_disk, False
    if named is None:
        try:
            found = resolve_ref(value, registry=registry)
        except LibraryRefError:
            return None
        if found is None:
            return None
        named, outside = found.path, found.is_outside(came_in)
    return Followed(
        document_path(named),
        named.absolute(),
        library_root(named, runtime=runtime),
        is_entry=True,
        outside=outside,
    )


def inline_children(orch: dict[str, Any]) -> Iterator[tuple[dict[str, Any], str, dict[str, Any]]]:
    """``(use effect, its text, the document in it)`` for every ``inline:``
    child of *orch* whose unrendered text parses as one, without the code
    fences that the run drops too."""
    for effect in _use_effects(orch):
        text = effect.get("inline")
        if isinstance(text, str) and (child := _parse_inline(text)) is not None:
            yield effect, text, child


def _use_places(orch: dict[str, Any]) -> dict[int, str]:
    """Where each `use` step of *orch* is (``effects[0].then[1]``), by the
    identity of its mapping."""
    from .provider_names import placed_effects

    places: dict[int, str] = {}
    for placed in placed_effects(orch):
        if placed.inline_in is None:
            places.setdefault(id(placed.effect), placed.place)
    return places


def _parse_inline(text: str) -> dict[str, Any] | None:
    """The document in an ``inline:`` child's unrendered *text*, if it parses
    as one."""
    from .use import _clean_yaml_fences

    try:
        child = read_yaml(_clean_yaml_fences(text))
    except (yaml.YAMLError, ValueError):
        # A calendar-invalid timestamp (`2024-02-30`) raises a bare
        # `ValueError`, never a `yaml.YAMLError` (`core/yaml_load.py`'s
        # own module doc) — just as unwalkable as a real parse error
        # for this scanner's own purposes, so it's skipped the same way.
        return None
    return child if isinstance(child, dict) else None


def load_orch(path: Path, *, file_cache: dict[Path, bytes] | None = None) -> dict[str, Any]:
    """Parse an orchestration file the way the run does, treating unreadable
    content as empty.

    One that the run's own loader (`cli.orchestration_loader`) rejects is
    read as plain YAML, last value wins: a `use` cycle through a child with a
    duplicate YAML key must still be found (#415), rather than let a document
    hide a cycle behind a parse error the run hasn't reached yet.

    *file_cache*, when given, is `cof check`'s own cache (#405): the same
    bytes a caller sharing it elsewhere already read for this path, not a
    second read.
    """
    as_run = _load_path_child_orch(path, file_cache=file_cache)
    if as_run:
        return as_run
    try:
        raw = read_file_cached(path, file_cache).decode("utf-8")
        data = read_yaml(raw.replace("\r\n", "\n").replace("\r", "\n"))
    except Exception:  # It can be any file: PyYAML raises more than its own errors.
        return {}
    return data if isinstance(data, dict) else {}


def _load_path_child_orch(
    path: Path, *, file_cache: dict[Path, bytes] | None = None
) -> dict[str, Any]:
    """Parse a `use: path:`/`orchestration:` child the way the run loads it
    (`cli.orchestration_loader.load_orchestration_file`, which also handles
    `.json`/`.toon`), for :func:`iter_use_path_children` -- unlike
    :func:`load_orch`, this walk is never fooled by a cycle hiding behind a
    parse error (it only follows `path:`/`orchestration:` edges, which the
    compiler itself loads the same way), so matching the run's own format
    support, and its duplicate-key rejection, matters more here than
    tolerating what the run would refuse: a child the run can't load names
    no secrets either, so it's skipped exactly like an unresolvable path.

    *file_cache*, when given, is `cof check`'s own cache (#405), shared the
    same way :func:`load_orch` shares it.
    """
    from ..cli.orchestration_loader import load_orchestration_file

    try:
        data = load_orchestration_file(path, file_cache=file_cache)
    except Exception:
        return {}
    return data if isinstance(data, dict) else {}


class Child(NamedTuple):
    """One document that another one uses."""

    #: Its path, or ``inline '<name>'``.
    label: str
    orch: dict[str, Any]
    #: ``None`` for an ``inline:`` child, which is part of the file it is in.
    path: Path | None
    #: Where its own paths lead from.
    folder: Path | None
    #: See :class:`Followed`.
    came_in: Path | None
    is_entry: bool = False
    named: Path | None = None
    outside: bool = False


def _start(
    root_path: Document | None,
    came_in: Path | None,
    *,
    registry: LibraryRegistry | None,
    runtime: dict[str, Any] | None,
) -> tuple[Path | None, Path | None]:
    """The folder that a walk of the document at *root_path* starts in, links
    followed as a run does, and the one it came in: *came_in*, or what tells
    for a document in the library cache. A text that stands for one there is
    still the user's own."""
    from ..cli.library_sources import library_root

    if root_path is None:
        return None, came_in
    if isinstance(root_path, DocumentText):
        return document_folder(root_path.stands_for), came_in
    if came_in is None and registry is not None and registry.is_cache_path(root_path):
        came_in = library_root(root_path, runtime=runtime)
    return document_folder(root_path), came_in


def _root_identity(root_path: Document | None) -> str | None:
    """What a `use` that leads back to the root finds there. ``None`` for a text:
    the path that it stands for leads to the file."""
    return str(document_path(root_path)) if isinstance(root_path, Path) else None


def iter_use_children(
    root_orch: dict[str, Any],
    *,
    root_path: Document | None = None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    into_entries: bool = True,
    registry: LibraryRegistry | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[Child]:
    """Every orchestration statically reachable from root_orch through `use`.

    The root excluded, each document once for every place it is used from
    where its own paths could lead elsewhere. `ref:` / `path:` children
    resolve exactly as :func:`detect_cycles` resolves them; an unresolvable
    reference is skipped (the run reports it). An `inline:` child is included when its
    unrendered text parses as YAML; what its Mustache tags render to only
    exists at run time, where `UseRuntime` checks the rendered document again.
    *came_in* is the folder that the root came in, for a library's document
    outside the library cache. *into_entries* false: not what a library entry
    uses in turn. *registry* is that of *runtime*, where the caller has it.
    """
    from .library_ref import build_registry

    registry = registry or build_registry(runtime)
    folder, came_in = _start(root_path, came_in, registry=registry, runtime=runtime)
    # The same file or text can lead to others from another folder, and be
    # another document under another format or as a library's. Reached from
    # outside (`Followed.outside`), it is another find.
    seen: set[tuple[Any, ...]] = set()
    if isinstance(root_path, Path):
        seen.add((document_path(root_path), root_path.suffix.lower(), came_in, False, False))
    out: list[Child] = []

    def visit(orch: dict[str, Any], folder: Path | None, came_in: Path | None) -> None:
        for kind, value in collect_use_refs(orch):
            found = follow_use(
                kind, value, parent_dir=folder, came_in=came_in, registry=registry,
                runtime=runtime,
            )  # fmt: skip
            if found is None:
                continue
            suffix = found.named.suffix.lower()
            key = (found.path, suffix, found.came_in, found.is_entry, found.outside)
            if key in seen:
                continue
            seen.add(key)
            child = load_orch(found.named, file_cache=file_cache)
            out.append(
                Child(
                    label=str(found.path),
                    orch=child,
                    path=found.path,
                    folder=found.path.parent,
                    came_in=found.came_in,
                    is_entry=found.is_entry,
                    named=found.named,
                    outside=found.outside,
                )
            )
            if into_entries or not found.is_entry:
                visit(child, found.path.parent, found.came_in)

        for effect, text, child in inline_children(orch):
            if (text, folder, came_in) in seen:
                continue
            seen.add((text, folder, came_in))
            label = f"inline '{effect.get('name') or 'use'}'"
            # Inline children have no directory of their own; nested `path:`
            # references resolve against the enclosing document's.
            out.append(Child(label, child, None, folder, came_in))
            visit(child, folder, came_in)

    visit(root_orch, folder, came_in)
    return out


def uses(
    orch: dict[str, Any],
    *,
    folder: Path | None,
    came_in: Path | None,
    registry: LibraryRegistry | None = None,
    runtime: dict[str, Any] | None = None,
) -> list[tuple[str, Followed | None]]:
    """``(value, where it leads)`` for every document that *orch* names,
    itself or in an ``inline:`` child's unrendered text; ``None`` for one that
    isn't found. Without a *registry*, only files are."""
    out: list[tuple[str, Followed | None]] = [
        (
            value,
            follow_use(
                kind, value, parent_dir=folder, came_in=came_in, registry=registry,
                runtime=runtime,
            ),
        )
        for kind, value in collect_use_refs(orch)
    ]  # fmt: skip
    for _effect, _text, child in inline_children(orch):
        out += uses(child, folder=folder, came_in=came_in, registry=registry, runtime=runtime)
    return out


def names_the_users_file(
    orch: dict[str, Any], *, folder: Path, came_in: Path, registry: LibraryRegistry
) -> bool:
    """Whether a library's document *orch*, itself or in an ``inline:`` child,
    names a place where only a file of the user's can be, though nothing may be
    there. That is a path to a file that isn't there: the run looks for it where
    its user is, too, and has the same answer for it as for one of the user's
    (``core.use.UseRuntime._check_file_reach``). It is also a library entry that
    is a link out of the libraries, wherever that leads
    (``LibraryRegistry.leads_to_the_users``). An ``orchestration:`` is a path
    where it is surely one, and else the name of an entry. *folder* is where the
    document's paths lead from, *came_in* the one it came in."""
    from .use import is_surely_a_path, resolve_use_file

    for kind, value in collect_use_refs(orch):
        if "{{" in value:
            continue
        if kind != "ref" and resolve_use_file(kind, value, document_dir=folder, came_in=came_in):
            continue  # It is there: `Followed.outside` says whose it is.
        is_a_path = kind == "path" or (kind == "orchestration" and is_surely_a_path(value))
        if is_a_path or registry.leads_to_the_users(value, came_in):
            return True
    return any(
        names_the_users_file(child, folder=folder, came_in=came_in, registry=registry)
        for _effect, _text, child in inline_children(orch)
    )


def iter_use_path_children(
    root_orch: dict[str, Any],
    *,
    root_path: Document | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[tuple[str, dict[str, Any], Path | None]]:
    """Every orchestration reachable from root_orch by following only
    `path:`/legacy `orchestration:` `use` edges, recursively.

    Returns ``(label, orch, parent_dir)`` triples, the root excluded, each
    file once, in the same order ``iter_use_children`` would visit them.
    Never follows a ``ref:`` edge (a library entry is always limited,
    whatever its parent's trust, so it never resolves the root's own
    secrets) or an ``inline:`` one (generated at run time, also always
    limited) -- a child named by `path:` inherits its parent's trust and so
    is the only kind this walk needs for a caller that resolves what a
    trusted root's own run would (`cof check`'s secrets listing). Resolves
    both the `path:` field and the legacy `orchestration:` one from the
    filesystem only, with no library fallback -- the chain the run's own
    `path:` field uses (`core.use.UseRuntime._resolve_orchestration`). A
    legacy `orchestration:` child the filesystem can't resolve is a library
    child once the run falls back for it, pinned and so untrusted
    (`UseRuntime._pin`) -- out of scope the same way a `ref:` child is,
    rather than walked as if trusted. An unresolvable `path:` is skipped,
    same as `iter_use_children`.
    """
    from .use import resolve_filesystem_use_path

    root_identity = _root_identity(root_path)
    seen: set[str] = {root_identity} if root_identity is not None else set()
    out: list[tuple[str, dict[str, Any], Path | None]] = []

    def visit(orch: dict[str, Any], parent_dir: Path | None) -> None:
        for kind, value in collect_use_refs(orch):
            if kind == "ref":
                continue
            named = resolve_filesystem_use_path(value, document_dir=parent_dir)
            resolved = document_path(named) if named is not None else None
            if named is None or resolved is None or str(resolved) in seen:
                continue
            seen.add(str(resolved))
            child = _load_path_child_orch(named, file_cache=file_cache)
            out.append((str(resolved), child, resolved.parent))
            visit(child, resolved.parent)

    visit(root_orch, document_folder(place_of(root_path)) if root_path is not None else None)
    return out


#: Effect type -> the `on_error` values under which it absorbs a failure
#: anywhere in its own subtree, rather than letting it propagate to
#: whatever encloses it -- matching each one's own run code: a `use`
#: (`core.use.UseRuntime.execute`'s own `except`, wrapping everything from
#: resolving the child through running it) and a `dynamic`
#: (`core.dynamic.DynamicRuntime`) under `skip`/`continue`; a `loop`
#: (`core.loop.LoopRuntime`) under `break`/`continue`. An `if`/`conditional`
#: is deliberately absent: its own `on_error` only ever covers a failed
#: *condition* (`core.conditional.ConditionalRuntime._decide_and_run`'s own
#: `try`/`except` wraps the condition eval alone) -- a failure inside the
#: branch it takes propagates regardless. A `reflector` has no `on_error`
#: field at all, so it can never absorb either.
_ABSORBING_ON_ERROR = {
    "use": frozenset({"skip", "continue"}),
    "dynamic": frozenset({"skip", "continue"}),
    "loop": frozenset({"break", "continue"}),
}


def _use_effects_by_tolerance(
    orch: dict[str, Any], *, tolerant: bool = False
) -> list[tuple[dict[str, Any], bool]]:
    """Every `use` effect anywhere in *orch*, paired with whether a failure
    reaching it is absorbed rather than failing the root's own check (#832).

    *tolerant*, true when *orch* itself was reached through a `use` effect
    (possibly in an enclosing document) whose own `on_error` already
    absorbs anything inside it: carried into every effect found here, and
    OR'd, going down, with every `dynamic`/`loop` on the path whose own
    `on_error` absorbs its own subtree (see :data:`_ABSORBING_ON_ERROR`) --
    once any of them does, every effect further down inherits it, the same
    width the run's own `try`/`except` gives that container. An
    `if`/`conditional` or `reflector` never changes it, matching the run
    (see :data:`_ABSORBING_ON_ERROR`'s own docstring); a `use` effect found
    here is also never itself recursed into for further containers --
    `UseEffect` carries no child-effect-list key of its own.
    """
    out: list[tuple[dict[str, Any], bool]] = []

    def walk(effects: Any, tolerant: bool) -> None:
        if not isinstance(effects, list):
            return
        for effect in effects:
            if not isinstance(effect, dict):
                continue
            effect_type = _text_in(effect, "type").lower()
            on_error = str(effect.get("on_error") or "fail").strip().lower()
            absorbs = on_error in _ABSORBING_ON_ERROR.get(effect_type, frozenset())
            if effect_type == "use":
                out.append((effect, tolerant or absorbs))
                continue
            for children in _child_lists(effect):
                walk(children, tolerant or absorbs)

    walk(orch.get("effects") or orch.get("steps") or [], tolerant)
    walk(orch.get("finally"), tolerant)
    return out


def _use_path_effects(
    orch: dict[str, Any], *, tolerant: bool = False
) -> list[tuple[dict[str, Any], bool]]:
    """Those of :func:`_use_effects_by_tolerance` that name a `path:`/legacy
    `orchestration:` child -- never a `ref:` or `inline:` one, each its own
    document (a library entry, or generated at run time) rather than a
    child of this one."""
    return [
        (effect, effect_tolerant)
        for effect, effect_tolerant in _use_effects_by_tolerance(orch, tolerant=tolerant)
        if not _text_in(effect, "ref")
        and not _text_in(effect, "inline")
        and (_text_in(effect, "path") or _text_in(effect, "orchestration"))
    ]


def uses_that_must_resolve(orch: dict[str, Any]) -> Iterator[dict[str, Any]]:
    """Every `use` effect of *orch*, or of an `inline:` child in it, that
    fails the run when the document it names isn't there: not one whose
    failure an `on_error` on the way down to it absorbs, which `cof check`
    only warns about, nor one whose name still has a Mustache tag in it."""
    for effect, tolerant in _use_effects_by_tolerance(orch):
        if tolerant:
            continue
        inline = _text_in(effect, "inline")
        named = (_text_in(effect, field) for field in ("ref", "path", "orchestration"))
        name = next(filter(None, named), "")
        if inline:
            child = _parse_inline(inline)
            if child is not None:
                yield from uses_that_must_resolve(child)
        elif name and "{{" not in name:
            yield effect


class ChildProblem(NamedTuple):
    #: The document that it is in.
    label: str
    message: str
    #: Where the root's `use` step is that leads to it.
    place: str
    #: For a warning that a path is one file beside the document and another in
    #: the working directory (`core.use.two_files_warning`), which says itself
    #: what document it is about.
    is_about_two_files: bool = False
    #: The key of that step with the path, if it is in the root itself.
    key: str | None = None
    #: If one of the rules of that document is broken, or can't be decided.
    rule: RuleProblem | None = None


def check_use_path_children(
    root_orch: dict[str, Any],
    *,
    root_path: Document | None = None,
    trusted: bool = False,
    runtime: dict[str, Any] | None = None,
    known_groups: frozenset[str] = frozenset(),
    file_cache: dict[Path, bytes] | None = None,
) -> tuple[list[ChildProblem], list[ChildProblem]]:
    """Every `use: path:`/legacy `orchestration:` child of *root_orch*,
    recursively, compiled the way a run of the root would compile it --
    the same resolution chain (`core.use.resolve_filesystem_use_path`),
    the same structural check a file named directly gets
    (`core.document_check.structural_errors`), the same project boundary
    and trust `core.compiler.compile_orchestration` enforces for a run's
    own child, and the same ambient `runtime.concurrency_groups` table
    (`core.compiler.unknown_concurrency_group_errors`) -- as
    ``(failures, warnings)``, each a list of :class:`ChildProblem`, in
    discovery order. A path that is two files (`core.use.two_files_warning`) is
    among the *warnings*, too. Both empty when every reachable child resolves,
    parses, validates and compiles; `cof check` fails the root on
    anything in *failures*, the same way the run itself would fail on
    reaching that child. A failure absorbed by any effect on the path
    from the root's own effect list down to it -- the failing `use`
    itself, or an enclosing `use`/`dynamic`/`loop`, in the same document
    or in one above it, whose own `on_error` absorbs a failure anywhere
    in its own subtree (see :data:`_ABSORBING_ON_ERROR`; an
    `if`/`conditional`'s own `on_error` never does, since it only ever
    covers a failed condition, never the branch it takes) -- lands in
    *warnings* instead: the run swallows that same failure there too, so
    it shouldn't fail a check the run itself would pass. A child reached
    more than once -- a diamond dependency, or two separate `use`
    effects naming the same file under a different `on_error`/`validate:`
    of their own -- is revisited once per distinct (path, tolerant,
    validate) combination it's reached under, the same way the run
    itself resolves and compiles each `use` effect's own child
    independently rather than reusing an earlier one's outcome; the same
    underlying failure found this way more than once is still reported
    exactly once, as an error if any reference to it is itself not
    tolerant, a warning only when every one of them is -- never as both.

    Unlike :func:`iter_use_path_children` (#611's secrets walk, tolerant
    of an unreachable child so a child the walk can't resolve never fails
    the root's own check on its own): that walk swallows every load/compile
    error as "no secrets to report" rather than naming it, never applies
    `validate: false`/a schema check of its own, and always compiles with
    the root's own trust even for a legacy `orchestration:` child that
    falls back to the library -- this function's own, stricter walk is
    the one to extend if a future caller needs the two to fully agree.
    A failure here is this function's whole point (#832): resolving,
    parsing, validating and compiling a child are exactly what the real
    run does before running it, so skipping any of them silently would
    let `cof check` pass a root whose run fails. So does a tool that no
    computer has, which is looked for in a `ref:` child, too (#1110). A legacy
    `orchestration:` child the filesystem can't resolve is still followed
    through the library, same as the run's own fallback, but checked
    limited (``trusted=False``) rather than inheriting the root's, since
    it is then someone else's document the moment it falls back
    (`core.use.UseRuntime.execute`'s own `child_trusted` check) -- reported
    the same way the run reports it rather than skipped silently for
    being library-resolved, and confined, when pinned, to that source's
    own cached tree (``lib.cache_path``) rather than the project
    containing the cache -- the same boundary
    `UseRuntime._confinement_root_for` gives a remote-pinned child.

    *file_cache*, when given, is `cof check`'s own cache (#405): a child's
    bytes, and any `{file: ...}` prompt source it declares, are read from
    disk at most once across every one of this walk's (up to four) visits
    to it, and shared with :func:`detect_cycles`'/:func:`iter_use_path_
    children`'s own reads of the same path in the same check.

    The library registry is built lazily, on the first child that actually
    needs it -- building it up front would make a document with a malformed
    `runtime.library.sources` of its own fail this check even when
    nothing in it ever reaches the library (#345's own tolerance, which
    this walk must keep).
    """
    from ..cli.library_sources import (
        LibrarySourceError,
        child_confinement_root,
        library_root,
    )
    from ..cli.orchestration_loader import load_orchestration_file
    from .compiler import compile_orchestration, unknown_concurrency_group_errors
    from .document_check import structural_errors
    from .document_rules import inline_in, prove_rules, rule_errors
    from .library_ref import LibraryRefError, build_registry, resolve_ref
    from .provider_names import unknown_tool_findings
    from .tool_param_check import tool_param_findings
    from .use import (
        orchestration_not_found_message,
        path_not_found_message,
        resolve_use_file,
        two_files_warning,
    )

    root_identity = _root_identity(root_path)
    seen: set[tuple[str, bool, bool]] = set()
    seen_entries: set[tuple[str, bool, bool]] = set()
    failures: list[ChildProblem] = []
    warnings: list[ChildProblem] = []
    two_files_warnings: list[ChildProblem] = []
    places = _use_places(root_orch)
    #: (label, message) -> whether it is currently reported as an error --
    #: the same underlying failure, reached again through a stricter or
    #: looser `use` on another path to it, is reported exactly once, as an
    #: error if any reference to it is itself not tolerant (#832).
    reported: dict[tuple[str, str], bool] = {}
    #: The root's own step that is being followed.
    root_step: list[str] = [""]
    registry_box: list[LibraryRegistry] = []

    def get_registry() -> LibraryRegistry:
        if not registry_box:
            registry_box.append(build_registry(runtime))
        return registry_box[0]

    def is_cached(path: Path) -> bool:
        try:
            return get_registry().is_cache_path(path)
        except LibrarySourceError:
            return False

    def report(
        tolerant: bool, label: str, message: str, rule: RuleProblem | None = None
    ) -> None:
        problem = ChildProblem(label, message, root_step[0], rule=rule)
        rkey = (label, message)
        already_error = reported.get(rkey)
        if already_error:
            return
        if already_error is False:
            if not tolerant:
                warnings[:] = [known for known in warnings if known[:2] != rkey]
                failures.append(problem)
                reported[rkey] = True
            return
        if tolerant:
            warnings.append(problem)
            reported[rkey] = False
        else:
            failures.append(problem)
            reported[rkey] = True

    def visit(
        orch: dict[str, Any],
        document_dir: Path | None,
        doc_trusted: bool,
        document_label: str | None,
        tolerant: bool,
        came_in: Path | None,
    ) -> None:
        for effect, effect_tolerant in _use_path_effects(orch, tolerant=tolerant):
            if orch is root_orch:
                root_step[0] = places.get(id(effect), "")
            name = effect.get("name") or "use"

            path_field = effect.get("path")
            if isinstance(path_field, str) and path_field.strip():
                is_path = True
                value = path_field.strip()
            else:
                is_path = False
                value = str(effect.get("orchestration")).strip()

            field = "path" if is_path else "orchestration"
            resolved = resolve_use_file(field, value, document_dir=document_dir, came_in=came_in)
            message = two_files_warning(
                name,
                value,
                document=document_label,
                document_dir=document_dir,
                came_in=came_in,
            )
            if message is not None and resolved is not None:
                key = None
                if orch is root_orch:
                    key = field
                problem = ChildProblem("", message, root_step[0], True, key)
                if problem not in two_files_warnings:
                    two_files_warnings.append(problem)
            child_trusted = doc_trusted
            is_entry = False
            confinement_override: Path | None = None
            if resolved is None and not is_path:
                try:
                    lib = resolve_ref(value, registry=get_registry())
                except (LibraryRefError, LibrarySourceError) as exc:
                    report(
                        effect_tolerant,
                        document_label or value,
                        f"Use effect '{name}': {exc}",
                    )
                    continue
                if lib is not None:
                    resolved = lib.path
                    is_entry = True
                    if lib.cache_path:
                        confinement_override = Path(lib.cache_path)

            if resolved is None:
                message = (
                    path_not_found_message(name, value)
                    if is_path
                    else orchestration_not_found_message(name, value)
                )
                report(effect_tolerant, document_label or value, message)
                continue

            # Normalized once here, same as the run's own `identity`
            # (`UseRuntime.execute`'s `str(document_path(resolved_path))`) --
            # every later use of *resolved*, including the text embedded
            # in a validation-failure message below, is this same
            # normalized path, not the possibly cwd-relative or
            # `..`-containing one `resolve_filesystem_use_path` returned,
            # so the embedded text stays the same regardless of the
            # caller's own cwd.
            resolved = document_path(resolved)
            key = str(resolved)
            if key == root_identity:
                continue
            # A file in the library cache is a library entry, whatever string
            # names it (`UseRuntime._is_library_child`): limited, like the
            # rest of what it brings along.
            is_entry = is_entry or (came_in is None and is_cached(resolved))
            child_came_in = came_in
            if is_entry:
                child_trusted = False
                child_came_in = library_root(resolved, runtime=runtime)
            # Keyed on (path, tolerant, validate), not the path alone: the
            # same child reached a second time through a stricter (or
            # looser) `use`, or with `validate:` set differently, is a
            # distinct reachability context the run re-evaluates from
            # scratch every time it takes that `use` -- so this check must
            # too, rather than silently skipping the second reference
            # because the first one already resolved fine (#832). At most
            # four visits per document (two `tolerant` values by two
            # `validate` values).
            check_validate = bool(effect.get("validate", True))
            seen_key = (key, effect_tolerant, check_validate)
            if seen_key in seen:
                continue
            seen.add(seen_key)

            try:
                child_orch = load_orchestration_file(resolved, file_cache=file_cache)
            except Exception as exc:
                report(effect_tolerant, key, str(exc))
                continue
            if not isinstance(child_orch, dict):
                continue

            if check_validate:
                schema_errors = structural_errors(child_orch)
                if schema_errors:
                    report(
                        effect_tolerant,
                        key,
                        f"Orchestration {resolved} validation failed:\n"
                        + "\n".join(f"  - {e}" for e in schema_errors),
                    )
                    continue

            child_document_dir = resolved.parent
            try:
                child_def = compile_orchestration(
                    file_cache=file_cache,
                    orch=child_orch,
                    root_name="prime",
                    document_dir=child_document_dir,
                    confinement_root=(
                        confinement_override
                        or child_confinement_root(
                            child_document_dir, runtime=runtime, came_in=came_in
                        )
                    ),
                    trusted=child_trusted,
                )
            except Exception as exc:
                report(effect_tolerant, key, str(exc))
                continue

            if known_groups:
                group_errors = unknown_concurrency_group_errors(child_def, known_groups)
                if group_errors:
                    report(
                        effect_tolerant,
                        key,
                        f"Orchestration {resolved} validation failed:\n"
                        + "\n".join(f"  - {e}" for e in group_errors),
                    )
                    continue

            report_tools(child_orch, resolved, effect_tolerant)
            if check_validate:
                report_rules(child_orch, resolved, effect_tolerant, child_came_in)
            visit(
                child_orch,
                child_document_dir,
                child_trusted,
                key,
                effect_tolerant,
                child_came_in,
            )

        for effect, effect_tolerant in _use_effects_by_tolerance(orch, tolerant=tolerant):
            if orch is root_orch:
                root_step[0] = places.get(id(effect), "")
            if ref := _text_in(effect, "ref"):
                validated = bool(effect.get("validate", True))
                visit_entry("ref", ref, document_dir, effect_tolerant, validated, came_in)
            else:
                visit_inline(effect, document_dir, effect_tolerant, came_in)

    def visit_inline(
        effect: dict[str, Any], folder: Path | None, tolerant: bool, came_in: Path | None
    ) -> None:
        """Of a document that is written in its step, without a tag in it, the
        ``rules:`` are looked at, and those of the ones in it."""
        text = _text_in(effect, "inline")
        child = _parse_inline(text) if text and "{{" not in text else None
        if child is None:
            return
        if effect.get("validate", True):
            report_rules(child, None, tolerant, came_in, name=effect.get("name"), folder=folder)
        for inner, inner_tolerant in _use_effects_by_tolerance(child, tolerant=tolerant):
            visit_inline(inner, folder, inner_tolerant, came_in)

    def report_tools(orch: dict[str, Any], path: Path, tolerant: bool) -> None:
        if errors := unknown_tool_findings(orch) or tool_param_findings(orch).errors:
            report(
                tolerant,
                str(path),
                f"Orchestration {path} validation failed:\n"
                + "\n".join(f"  - {error}" for error in errors),
            )

    def report_rules(
        orch: dict[str, Any],
        path: Path | None,
        tolerant: bool,
        came_in: Path | None,
        *,
        name: str | None = None,
        folder: Path | None = None,
    ) -> None:
        """What a run that comes to this document would say of its ``rules:``. One
        without a *path* is in the step *name*, and its paths lead from *folder*.
        What else is wrong with it is not said here."""
        if not orch.get("rules") or structural_errors(orch):
            return
        where: dict[str, Any] = {
            "root_path": path or inline_in(folder),
            "runtime": runtime, "came_in": came_in, "file_cache": file_cache,
        }  # fmt: skip
        label = str(path) if path is not None else f"inline '{name or 'use'}'"
        if errors := rule_errors(orch, **where):
            which = "Inline orchestration" if path is None else f"Orchestration {path}"
            listed = "\n".join(f"  - {error}" for error in errors)
            report(tolerant, label, f"{which} validation failed:\n{listed}")
            return
        own = path.parent if path is not None else None
        try:
            root = compile_orchestration(
                orch=orch, document_dir=own, trusted=True, file_cache=file_cache,
                confinement_root=own
                and child_confinement_root(own, runtime=runtime, came_in=came_in),
            )  # fmt: skip
        except Exception:
            return
        proven = prove_rules(orch, root, **where)
        for broken in proven.broken:
            report(tolerant, label, broken.sentence, broken)
        for doubt in proven.undecided:
            report(True, label, doubt.sentence, doubt)

    def visit_entry(
        kind: str,
        value: str,
        folder: Path | None,
        tolerant: bool,
        validated: bool,
        came_in: Path | None,
    ) -> None:
        """A library's document, and what it uses in turn, belongs to somebody
        else: only a tool that no computer has is looked for in it (#1110), and
        ``params`` that its tool refuses (#1179), and its ``rules:``, if the run does
        (*validated*).
        One that isn't there is preflight's to report."""
        try:
            registry = get_registry()
        except LibrarySourceError:
            return
        found = follow_use(
            kind, value, parent_dir=folder, came_in=came_in, registry=registry,
            runtime=runtime,
        )  # fmt: skip
        if found is None or (str(found.path), tolerant, validated) in seen_entries:
            return
        seen_entries.add((str(found.path), tolerant, validated))
        entry = load_orch(found.named, file_cache=file_cache)
        report_tools(entry, found.path, tolerant)
        if validated:
            report_rules(entry, found.path, tolerant, found.came_in)
        for effect, effect_tolerant in _use_effects_by_tolerance(entry, tolerant=tolerant):
            named = ((kind, _text_in(effect, kind)) for kind in ("ref", "path", "orchestration"))
            kind, value = next((each for each in named if each[1]), ("", ""))
            if value:
                own = bool(effect.get("validate", True))
                visit_entry(
                    kind, value, found.path.parent, effect_tolerant, own, found.came_in
                )
            else:
                visit_inline(effect, found.path.parent, effect_tolerant, found.came_in)

    root_came_in = None
    if isinstance(root_path, Path) and is_cached(root_path):
        root_came_in = library_root(root_path, runtime=runtime)
    visit(
        root_orch,
        document_folder(place_of(root_path)) if root_path is not None else None,
        trusted,
        str(document_path(place_of(root_path))) if root_path is not None else None,
        False,
        root_came_in,
    )
    return failures, [*two_files_warnings, *warnings]

def detect_cycles(
    root_orch: dict[str, Any],
    *,
    root_path: Document | None = None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[str] | None:
    """Walk the static `use:` graph from root_orch.

    Returns None if no cycle is found. Returns a list of orchestration paths
    forming the cycle if one is detected (e.g. ['/A.yml', '/B.yml', '/A.yml']).

    `root_path` is the path of the root orchestration if it was loaded from disk;
    used both as a node identity for the root and to scope parent-relative paths.
    A text that stands for the document there only does the latter: a child that
    uses that path gets the file, which is a cycle only if the file leads back.
    `runtime` is the resolved runtime config; its `library.sources` decide which
    sources `ref:` edges may traverse (curation-only when omitted). *came_in* as
    in :func:`iter_use_children`.

    *file_cache*, when given, is `cof check`'s/the run's own cache (#405):
    a `path:` child this walk reads shares it with the other reads of the
    same cycle, rather than reading it again.
    """
    found = find_cycle(
        root_orch, root_path=root_path, runtime=runtime, came_in=came_in, file_cache=file_cache
    )
    return found[0] if found is not None else None


def find_cycle(
    root_orch: dict[str, Any],
    *,
    root_path: Document | None = None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> tuple[list[str], str] | None:
    """:func:`detect_cycles`, with the place of the step of *root_orch* that
    leads into the cycle."""
    from .library_ref import build_registry

    registry = build_registry(runtime)
    leads_there: list[tuple[str, str]] = []
    cache: dict[str, dict[str, Any]] = {}

    def load(found: Followed) -> dict[str, Any]:
        key = str(found.path)
        if key not in cache:
            cache[key] = load_orch(found.named, file_cache=file_cache)
        return cache[key]

    # Three-color DFS: 0=unvisited, 1=on-stack, 2=done.
    color: dict[str, int] = {}
    parent_chain: list[str] = []

    def visit(
        orch: dict[str, Any], identity: str, parent_dir: Path | None, came_in: Path | None
    ) -> list[str] | None:
        state = color.get(identity, 0)
        if state == 1:
            # Cycle: find where identity appears in chain and slice
            try:
                idx = parent_chain.index(identity)
            except ValueError:
                idx = 0
            return [*parent_chain[idx:], identity]
        if state == 2:
            return None

        color[identity] = 1
        parent_chain.append(identity)
        try:
            for kind, value in collect_use_refs(orch):
                found = follow_use(
                    kind, value, parent_dir=parent_dir, came_in=came_in, registry=registry,
                    runtime=runtime,
                )  # fmt: skip
                if found is None:
                    # Unresolvable reference — not a cycle issue. Skip.
                    continue
                child = load(found)
                cycle = visit(child, str(found.path), found.path.parent, found.came_in)
                if cycle is not None:
                    if len(parent_chain) == 1:
                        leads_there.append((kind, value))
                    return cycle
        finally:
            parent_chain.pop()
            color[identity] = 2

        return None

    root_identity = _root_identity(root_path) or "<root>"
    start = _start(root_path, came_in, registry=registry, runtime=runtime)
    cycle = visit(root_orch, root_identity, *start)
    if cycle is None:
        return None
    for effect in _use_effects(root_orch) if leads_there else ():
        kind, value = leads_there[0]
        fields = ("ref",) if kind == "ref" else ("path", "orchestration")
        if any(_text_in(effect, field) == value for field in fields):
            return cycle, _use_places(root_orch).get(id(effect), "")
    return cycle, ""
