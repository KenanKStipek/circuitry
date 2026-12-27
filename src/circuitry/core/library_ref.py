"""Cross-source resolution for `use ref:`, with recorded commit pins.

A `use` effect's `ref:` used to be a curation-only lookup. It now resolves
through the same :class:`~circuitry.cli.library_sources.LibraryRegistry` the
CLI uses, so an orchestration can compose across every configured source:

* bare refs (`utilities/critique`) search sources in precedence order;
* source-qualified refs (`hub:utilities/critique`) hit exactly that source.

Remote (github) sources are served from a SHA-pinned local cache, so every
resolution against one is recorded as a **pin** — source, ref, commit SHA, and
the cache path it resolved to. Pins land in the run state at
``runtime.library_refs``, which is what makes a re-run reproducible from cache
with the network unplugged.

A ref whose source has never been refreshed is a *configuration* failure, not a
runtime one, and one that no source has is a mistake in the document:
:func:`check_use_refs` walks the static `use` graph at validate/preflight time
and reports both, so a run never dies half-way through for either.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry, LibrarySource

#: Key under which pins accumulate on the shared mutable runtime config.
#: Private (leading underscore) by the same convention as `_use_call_stack`.
PINS_KEY = "_library_pins"

#: Where pins surface in the serialised run state.
STATE_KEY = "library_refs"


class LibraryRefError(ValueError):
    """A `ref:` that cannot resolve *yet* — the fix is a command, not an edit."""


@dataclass(frozen=True)
class ResolvedRef:
    """A resolved `use ref:`, plus everything needed to reproduce it."""

    ref: str
    source: str
    path: Path
    sha: str | None = None
    cache_path: str | None = None
    ambiguous_sources: list[str] = field(default_factory=list)
    #: Whether it is a link to a file that is in no library.
    leads_out: bool = False

    def is_outside(self, came_in: Path | None) -> bool:
        """Whether a library's document that came in the folder *came_in*
        gets at one of the user's files by this: a link to one that is in no
        library, nor in that folder. ``None`` for the user's own document,
        which may."""
        from .prompt_files import in_its_folder, leads_into

        return (
            came_in is not None
            and self.leads_out
            and not leads_into(in_its_folder(self.path), came_in)
        )

    def as_pin(self) -> dict[str, Any]:
        """The state-shaped record written to ``runtime.library_refs``."""
        return {
            "ref": self.ref,
            "source": self.source,
            "path": str(self.path),
            "sha": self.sha,
            "cache_path": self.cache_path,
            "resolved_at": datetime.now(timezone.utc).isoformat(),
        }


def build_registry(runtime: dict[str, Any] | None = None) -> LibraryRegistry:
    """A registry for the given runtime config (curation-only when absent)."""
    from ..cli.library_sources import LibraryRegistry

    return LibraryRegistry.from_runtime(runtime)


def resolve_ref(
    ref: str,
    *,
    runtime: dict[str, Any] | None = None,
    registry: LibraryRegistry | None = None,
) -> ResolvedRef | None:
    """Resolve a bare or source-qualified `ref:` across configured sources.

    Returns ``None`` when nothing matches, and raises
    :class:`LibraryRefError` when the only reason it could not match is a
    source that has never been fetched — that distinction is what lets
    preflight fail loudly on a stale cache while leaving genuine typos to the
    caller's own "not found" message.
    """
    registry = registry if registry is not None else build_registry(runtime)
    source_name, _bare = registry.split_ref(ref)

    if source_name is not None:
        source = registry.get_source(source_name)
        if source is not None:
            _require_fetched(ref, source)

    resolution = registry.resolve(ref)
    path = resolution.path if resolution is not None else None
    if resolution is None or path is None:
        # Nothing matched. If any candidate source cannot serve entries yet,
        # that is the actionable cause — surface it instead of "not found".
        unfetched = _unfetched(registry, only=source_name)
        if unfetched:
            raise LibraryRefError(_refresh_message(ref, unfetched))
        return None

    entry = resolution.entry
    source = registry.get_source(entry.source)
    sha, cache_path = _pin_fields(source, path)
    return ResolvedRef(
        ref=ref,
        source=entry.source,
        path=path,
        sha=sha,
        cache_path=cache_path,
        ambiguous_sources=list(resolution.ambiguous_sources),
        leads_out=registry.leads_out(path),
    )


def record_pin(runtime_config: dict[str, Any] | None, resolved: ResolvedRef) -> None:
    """Append a pin to the run's shared runtime config, deduped by identity.

    The runtime config dict is threaded through every nested `use`, so pins
    recorded deep in a chain still reach the root run state.
    """
    if runtime_config is None:
        return
    pins = runtime_config.setdefault(PINS_KEY, [])
    if not isinstance(pins, list):  # pragma: no cover - defensive
        return
    identity = (resolved.ref, resolved.source, str(resolved.path))
    for existing in pins:
        if not isinstance(existing, dict):
            continue
        if (existing.get("ref"), existing.get("source"), existing.get("path")) == identity:
            return
    pins.append(resolved.as_pin())


def collect_pins(runtime_config: dict[str, Any] | None) -> list[dict[str, Any]]:
    """Every pin recorded during a run, in resolution order."""
    if not runtime_config:
        return []
    pins = runtime_config.get(PINS_KEY)
    if not isinstance(pins, list):
        return []
    return [dict(p) for p in pins if isinstance(p, dict)]


def check_use_refs(
    orch: dict[str, Any],
    *,
    root_path: Path | None = None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
) -> list[tuple[str, str, bool]]:
    """Every `ref:` in the static `use` graph that the run could not resolve,
    as ``(ref, message, absorbed)``: a library that was never fetched, with the
    command that fetches it, or an entry that is in none of them, in the words
    of the step itself. Nothing is fetched, and no pin is recorded.

    *absorbed* is whether every `use` of it is under an `on_error` that
    absorbs its failure (:func:`~circuitry.core.cycle_check.uses_by_tolerance`).
    A ref with a Mustache tag in it is left to the run. Traversal follows
    resolved children across sources (cache paths included) so a ref buried
    three orchestrations deep still fails early. *came_in* as in
    :func:`~circuitry.core.cycle_check.iter_use_children`.
    """
    from .cycle_check import _start, _text_in, follow_use, load_orch, uses_by_tolerance
    from .use import ref_not_found_message

    if not uses_by_tolerance(orch):
        return []
    registry = build_registry(runtime)
    problems: dict[tuple[str, str], bool] = {}
    visited: set[tuple[Path, Path | None, bool]] = set()

    def walk(
        node: dict[str, Any], folder: Path | None, came_in: Path | None, absorbed: bool
    ) -> None:
        for effect, tolerant in uses_by_tolerance(node, tolerant=absorbed):
            ref = _text_in(effect, "ref")
            value = ref or _text_in(effect, "path") or _text_in(effect, "orchestration")
            if not value or "{{" in ref:
                continue
            if ref:
                try:
                    missing = resolve_ref(ref, registry=registry) is None
                    message = ref_not_found_message(
                        _text_in(effect, "name") or "use", ref, registry=registry, came_in=came_in
                    )
                except LibraryRefError as exc:
                    missing, message = True, str(exc)
                if missing:
                    key = (ref, message)
                    problems[key] = tolerant and problems.get(key, True)
                    continue
            found = follow_use(
                "ref" if ref else "path", value, parent_dir=folder, came_in=came_in,
                registry=registry, runtime=runtime,
            )  # fmt: skip
            if found is None or (found.path, found.came_in, tolerant) in visited:
                continue
            visited.add((found.path, found.came_in, tolerant))
            walk(load_orch(found.named), found.path.parent, found.came_in, tolerant)

    walk(orch, *_start(root_path, came_in, registry=registry, runtime=runtime), False)
    return [(ref, message, absorbed) for (ref, message), absorbed in problems.items()]


# ── internals ────────────────────────────────────────────────────────────────


def _require_fetched(ref: str, source: LibrarySource) -> None:
    notice = _notice(source)
    if notice:
        raise LibraryRefError(_refresh_message(ref, [(source.name, notice)]))


def _unfetched(
    registry: LibraryRegistry, *, only: str | None = None
) -> list[tuple[str, str]]:
    out: list[tuple[str, str]] = []
    for source in registry.sources:
        if only is not None and source.name != only:
            continue
        notice = _notice(source)
        if notice:
            out.append((source.name, notice))
    return out


def _notice(source: LibrarySource) -> str | None:
    notice = getattr(source, "notice", None)
    if not callable(notice):
        return None
    message = notice()
    return str(message) if message else None


def _refresh_message(ref: str, unfetched: list[tuple[str, str]]) -> str:
    commands = " ".join(f"`cof library refresh {name}`" for name, _ in unfetched)
    detail = " ".join(notice for _, notice in unfetched)
    return (
        f"use ref {ref!r} cannot be resolved: {detail} "
        f"Run {commands} before this orchestration runs."
    )


def _pin_fields(
    source: LibrarySource | None, path: Path
) -> tuple[str | None, str | None]:
    """Commit SHA and cache directory, for sources that pin one (github)."""
    if source is None:
        return (None, None)
    sha = getattr(source, "cached_sha", None)
    if not isinstance(sha, str) or not sha:
        return (None, None)
    entries_dir = getattr(source, "entries_dir", None)
    cache_path = str(entries_dir) if isinstance(entries_dir, Path) else str(path.parent)
    return (sha, cache_path)
