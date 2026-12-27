"""Cross-source resolution for `use ref:`, and the record of what was used.

A `use` effect's `ref:` used to be a curation-only lookup. It now resolves
through the same :class:`~circuitry.cli.library_sources.LibraryRegistry` the
CLI uses, so an orchestration can compose across every configured source:

* bare refs (`utilities/critique`) search sources in precedence order;
* source-qualified refs (`hub:utilities/critique`) hit exactly that source.

Every entry that a run uses is recorded as a **pin**: source, ref, path and,
for a remote (github) source, the commit that its cache was at. The run state
has them at ``runtime.library_refs``, one list for the run, however deep a
document was used. They are a record. Nothing reads them to choose a commit: a
ref always resolves to what the cache has now, and only ``cof library refresh``
changes that. A resumed run goes on with the saved list, and warns about a ref
that is at another commit since.

A ref whose source has never been refreshed is a *configuration* failure, not a
runtime one: :func:`check_use_refs` walks the static `use` graph at
validate/preflight time and reports the exact ``cof library refresh <source>``
command needed, so a run never dies half-way through for a missing cache.
"""

from __future__ import annotations

import threading
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry, LibrarySource
    from .document_text import Document

#: Where the runtime config has the run's :class:`LibraryPins`. A `use` hands its
#: child a copy of that dict, which has the same object.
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


class LibraryPins:
    """Every library entry that a run has used, each once, in the order of their
    first use, and what the run has said about the files it takes instead.
    Branches of a tree add to it at the same time.

    *saved* is what the run that is being resumed had on its list."""

    def __init__(self, saved: Any = None) -> None:
        entries = saved if isinstance(saved, list) else []
        self._pins: list[dict[str, Any]] = [dict(p) for p in entries if isinstance(p, dict)]
        #: The commit that the resumed run used last, by ref and source.
        self._saved_commits = {
            (pin.get("ref"), pin.get("source")): pin["sha"]
            for pin in self._pins
            if isinstance(pin.get("sha"), str)
        }
        self._warnings: list[str] = []
        self._said: set[str] = set()
        self._lock = threading.Lock()

    def record(self, resolved: ResolvedRef) -> None:
        pin = resolved.as_pin()
        with self._lock:
            if not any(same_entry(known, pin) for known in self._pins):
                self._pins.append(pin)
            if resolved.sha is None:
                return
            # Taken out, so that it is said once for each ref.
            before = self._saved_commits.pop((resolved.ref, resolved.source), resolved.sha)
            if before != resolved.sha:
                self._warnings.append(
                    f"use {resolved.ref!r}: it is at commit {resolved.sha[:7]} now; "
                    f"the run that is being resumed used {before[:7]}."
                )

    def is_first_time(self, message: str) -> bool:
        """Whether nobody has asked this about *message* before."""
        with self._lock:
            is_first = message not in self._said
            self._said.add(message)
            return is_first

    def entries(self) -> list[dict[str, Any]]:
        with self._lock:
            return [dict(pin) for pin in self._pins]

    def take_warnings(self) -> list[str]:
        """The warnings since the last call."""
        with self._lock:
            taken, self._warnings = self._warnings, []
            return taken


def same_entry(one: dict[str, Any], other: dict[str, Any]) -> bool:
    return all(one.get(key) == other.get(key) for key in ("ref", "source", "path", "sha"))


def record_pin(runtime_config: dict[str, Any] | None, resolved: ResolvedRef) -> None:
    """Put *resolved* on the list of the run that *runtime_config* belongs to."""
    if runtime_config is not None:
        runtime_config.setdefault(PINS_KEY, LibraryPins()).record(resolved)


def is_first_time(runtime_config: dict[str, Any], message: str) -> bool:
    """Whether the run that *runtime_config* belongs to has yet to say
    *message*."""
    said: LibraryPins = runtime_config.setdefault(PINS_KEY, LibraryPins())
    return said.is_first_time(message)


def check_use_refs(
    orch: dict[str, Any],
    *,
    root_path: Document | None = None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
) -> list[tuple[str, str]]:
    """Walk the static `use` graph, reporting refs that need a refresh.

    Returns ``(ref, message)`` pairs — empty when every reachable `ref:` can be
    served from what is on disk right now. Unresolvable refs are *not* reported
    here: only a never-fetched source is, because that is the failure a command
    can fix. Traversal follows resolved children across sources (cache paths
    included) so a ref buried three orchestrations deep still fails early.
    *came_in* as in :func:`~circuitry.core.cycle_check.iter_use_children`.
    """
    from .cycle_check import _start, collect_use_refs, follow_use, load_orch

    registry = build_registry(runtime)
    problems: list[tuple[str, str]] = []
    seen_refs: set[str] = set()
    visited: set[str] = set()

    def walk(node: dict[str, Any], folder: Path | None, came_in: Path | None) -> None:
        for kind, value in collect_use_refs(node):
            if kind == "ref":
                if value in seen_refs:
                    continue
                seen_refs.add(value)
                try:
                    resolve_ref(value, registry=registry)
                except LibraryRefError as exc:
                    problems.append((value, str(exc)))
                    continue
            found = follow_use(
                kind, value, parent_dir=folder, came_in=came_in, registry=registry,
                runtime=runtime,
            )  # fmt: skip
            if found is None or str(found.path) in visited:
                continue
            visited.add(str(found.path))
            walk(load_orch(found.named), found.path.parent, found.came_in)

    walk(orch, *_start(root_path, came_in, registry=registry, runtime=runtime))
    return problems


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
    from ..cli.library_sources import refresh_command

    commands = " ".join(f"`{refresh_command(name)}`" for name, _ in unfetched)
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
