"""Library source registry — where `cof list/info/run/eject` find orchestrations.

A *library source* is anything that can enumerate orchestration entries and
resolve a name to a file on disk. The bundled curation library is one source;
a folder of local `*.yml` files is another; a GitHub repository subtree (served
from a SHA-pinned local cache) is a third. Sources are declared in config under
`runtime.library.sources` and are ordered — earlier entries win when a bare
name matches in more than one source.

```json
{
  "runtime": {
    "library": {
      "sources": [
        {"type": "curation"},
        {"type": "folder", "name": "local", "path": "./orchestrations"},
        {"type": "github", "name": "hub", "repo": "owner/name", "path": "library/"}
      ]
    }
  }
}
```

Only `refresh()` may touch the network; `list_entries()`/`resolve()` are always
local reads, which keeps every other command usable offline.

When `sources` is absent the registry defaults to `[{"type": "curation"}]`,
which makes zero-config behaviour byte-identical to the pre-registry CLI.

Names may be *source-qualified* as `"<source>:<name>"` (e.g. `local:my_pipeline`),
which bypasses precedence entirely. Bare names search sources in order.
"""

from __future__ import annotations

import json
import os
import shlex
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Protocol, cast, runtime_checkable

import yaml  # type: ignore[import-untyped]

from ..core.finding import Finding
from ..core.prompt_files import NotFollowed, document_path, path_is_inside, real_path
from .config import CircuitryConfig
from .registry import _curation_dir, _name_matches, _normalise_entry, load_index

FOLDER_SUFFIXES = (".yml", ".yaml")

CURATION_SOURCE_NAME = "curation"

DEFAULT_SOURCES: list[dict[str, Any]] = [{"type": "curation"}]


class LibrarySourceError(ValueError):
    """Raised when `runtime.library.sources` is malformed."""

    def __init__(self, message: str) -> None:
        super().__init__(Finding(message, "invalid-config"))


class LibraryFetchError(RuntimeError):
    """Raised when a remote source cannot be refreshed (network, auth, 404…)."""


def refresh_command(name: str) -> str:
    """The command that fetches source *name*, to copy into a shell. The name
    can be anybody's text: a document brings sources of its own.

    One with a character that would not show as itself (a line break, a
    terminal's escape sequence) is written in ``$'...'``, on one line.
    """
    if all(c.isprintable() for c in name):
        return f"cof library refresh {shlex.quote(name)}"
    quoted = "".join(
        f"\\{c}"
        if c in "\\'"
        else c
        if c.isprintable()
        else "".join(f"\\{byte:03o}" for byte in c.encode("utf-8", "surrogatepass"))
        for c in name
    )
    return f"cof library refresh $'{quoted}'"


@dataclass(frozen=True)
class RefreshResult:
    """Outcome of refreshing one source, for `cof library refresh` output."""

    source: str
    status: str  # "updated" | "unchanged" | "skipped"
    sha: str | None = None
    detail: str = ""

    def summary(self) -> str:
        pinned = f" ({self.sha[:7]})" if self.sha else ""
        suffix = f" — {self.detail}" if self.detail else ""
        return f"{self.source}: {self.status}{pinned}{suffix}"


@dataclass(frozen=True)
class Entry:
    """A single orchestration exposed by a library source."""

    name: str
    category: str
    metadata: dict[str, Any] = field(default_factory=dict)
    source: str = ""
    path: Path | None = None

    @property
    def qualified_name(self) -> str:
        """`"<source>:<name>"` — always unambiguous."""
        return f"{self.source}:{self.name}"

    def as_dict(self, *, include_source: bool) -> dict[str, Any]:
        """Legacy index-shaped dict, optionally carrying the source name.

        The un-sourced shape is byte-identical to what `registry.load_index()`
        produced before sources existed, which is what keeps `cof list --json`
        stable for zero-config users.
        """
        payload = dict(self.metadata)
        if include_source:
            payload["source"] = self.source
        return payload


@runtime_checkable
class LibrarySource(Protocol):
    """Anything that can enumerate and resolve orchestrations."""

    name: str

    def list_entries(self) -> list[Entry]:
        """Return every entry this source exposes, in display order."""
        ...

    def resolve(self, ref: str) -> Path | None:
        """Resolve a (source-local, unqualified) name to a file path."""
        ...


# ── curation source ──────────────────────────────────────────────────────────


class CurationSource:
    """The bundled curation library at `src/circuitry/curation/`."""

    #: Ships inside the package — there is never anything to fetch.
    REFRESHABLE = False

    def __init__(self, name: str = CURATION_SOURCE_NAME) -> None:
        self.name = name

    @property
    def root(self) -> Path:
        """The folder its entries are in."""
        return _curation_dir()

    def provenance(self) -> dict[str, str]:
        """Where these entries came from, for the TUI detail pane.

        Deliberately no path: the curation library ships inside the package,
        so its location is an install detail, not something a reader can act
        on the way a folder path or a pinned SHA is.
        """
        return {"type": "curation"}

    def list_entries(self) -> list[Entry]:
        root = _curation_dir()
        entries: list[Entry] = []
        for raw in load_index():
            rel = str(raw.get("file", ""))
            entries.append(
                Entry(
                    name=str(raw.get("name", "")),
                    category=str(raw.get("category", "")),
                    metadata=raw,
                    source=self.name,
                    path=(root / rel) if rel else None,
                )
            )
        return entries

    def resolve(self, ref: str) -> Path | None:
        # Delegate to the original resolver so curation behaviour — manifest
        # lookup, then the slash-delimited filesystem walk — is unchanged.
        from .registry import resolve_bundled

        return resolve_bundled(ref)

    def refresh(self) -> None:  # pragma: no cover - nothing is cached
        return None


# ── folder source ────────────────────────────────────────────────────────────


class FolderSource:
    """A directory of `*.yml` / `*.yaml` orchestrations, scanned recursively.

    Metadata comes from an optional `manifest.json` at the folder root (same
    shape as the curation manifest: `{"entries": [...]}`). Files not covered by
    the manifest — or every file, when there is no manifest — get metadata
    derived from the YAML itself: description from the leading comment block or
    the first prompt template, inputs from `interface.inputs`.
    """

    #: A local directory is always current; re-reading it is not a fetch.
    REFRESHABLE = False

    def __init__(
        self, name: str, path: Path, *, hides: Callable[[Path], bool] | None = None
    ) -> None:
        self.name = name
        self.path = path
        #: Which files aren't there for whoever asks
        #: (:meth:`LibraryRegistry.without_links_out`).
        self._hides = hides
        self._cache: list[Entry] | None = None
        self._known_places: list[Path] | None = None
        self._manifest: dict[str, dict[str, Any]] | None = None

    @property
    def root(self) -> Path:
        """The folder its entries are in."""
        return self.path

    def refresh(self) -> None:
        """Drop the cached scan so the next `list_entries()` re-reads disk."""
        self._cache = self._known_places = self._manifest = None

    def provenance(self) -> dict[str, str]:
        """Where these entries came from, for `cof info` and the TUI detail pane."""
        return {"type": "folder", "path": str(self.path)}

    def list_entries(self) -> list[Entry]:
        if self._cache is None:
            self._cache = self._scan()
        return list(self._cache)

    def resolve(self, ref: str) -> Path | None:
        for entry in self.list_entries():
            stem = entry.path.stem if entry.path is not None else ""
            if _name_matches(ref, entry.name, stem):
                return entry.path
        return None

    def place_of(self, ref: str, *, counts: Callable[[Path], bool]) -> Path | None:
        """Where :meth:`resolve` finds *ref*, if a link that *counts* is an entry
        wherever it leads. No entry is read for it."""
        for place in self._places():
            _rel, name, raw = self._named(place)
            name = str((raw or {}).get("name") or name or place.stem)
            if _name_matches(ref, name, place.stem) and (os.path.isfile(place) or counts(place)):
                return place
        return None

    # -- internals ----------------------------------------------------------

    def _scan(self) -> list[Entry]:
        if not self.path.exists() or not self.path.is_dir():
            return []

        entries: list[Entry] = []
        for file_path in self._places():
            # (In this order: a link that goes in a circle leads nowhere.)
            if not os.path.isfile(file_path) or (self._hides and self._hides(file_path)):
                continue
            rel, name, raw = self._named(file_path)
            if raw is None:
                metadata = derive_metadata(file_path, name=name, rel=rel)
            else:
                metadata = _normalise_entry({**raw, "file": rel, "name": raw.get("name") or name})
            entries.append(
                Entry(
                    name=str(metadata.get("name") or name),
                    category=str(metadata.get("category") or ""),
                    metadata=metadata,
                    source=self.name,
                    path=file_path,
                )
            )
        return entries

    def _places(self) -> list[Path]:
        """Every name of an orchestration in the folder, in the order they win.
        One can be a link that leads nowhere, or a folder."""
        if self._known_places is None:
            # (`Path.rglob` of Python 3.10 ends a folder at a link that it may not follow.)
            found = [
                Path(folder, name)
                for folder, folders, files in os.walk(self.path)
                for name in (*folders, *files)
                if os.path.normcase(name).endswith(FOLDER_SUFFIXES)
            ]
            self._known_places = sorted(
                found, key=lambda p: p.relative_to(self.path).as_posix()
            )
        return self._known_places

    def _named(self, place: Path) -> tuple[str, str, dict[str, Any] | None]:
        """*place* as seen from the folder, the same without its suffix, and what
        the manifest has of it."""
        if self._manifest is None:
            self._manifest = self._load_manifest()
        rel = place.relative_to(self.path).as_posix()
        name = rel.rsplit(".", 1)[0]
        return rel, name, self._manifest.get(rel) or self._manifest.get(name)

    @property
    def manifest_path(self) -> Path:
        return self.path / "manifest.json"

    def _load_manifest(self) -> dict[str, dict[str, Any]]:
        """Index the folder's optional `manifest.json` by `file` and by `name`."""
        if self._hides and self._hides(self.manifest_path):
            return {}
        if not os.path.isfile(self.manifest_path):  # Reading a pipe would wait for ever.
            return {}
        try:
            data = json.loads(self.manifest_path.read_text(encoding="utf-8"))
        except (ValueError, OSError, RecursionError):
            return {}
        if not isinstance(data, dict):
            return {}
        raw_entries = data.get("entries") or data.get("orchestrations") or []
        if not isinstance(raw_entries, list):
            return {}

        indexed: dict[str, dict[str, Any]] = {}
        for raw in raw_entries:
            if not isinstance(raw, dict):
                continue
            file_key = str(raw.get("file") or "")
            name_key = str(raw.get("name") or "")
            if file_key:
                indexed[file_key] = raw
            if name_key:
                indexed.setdefault(name_key, raw)
        return indexed


#: What a listing says of a file that is no YAML mapping.
_NOT_READABLE = "(can't be read as a document)"


def derive_metadata(path: Path, *, name: str, rel: str) -> dict[str, Any]:
    """Build an index-shaped metadata dict for an unmanifested orchestration.
    It can be any file, and never raises for what is in it."""
    text, data = "", None
    try:
        text = path.read_text(encoding="utf-8")
        data = yaml.safe_load(text) or {}
    except Exception:  # PyYAML raises more than its own errors.
        pass
    if isinstance(data, dict):
        description = _derive_description(text, data)
    else:
        data, description = {}, _NOT_READABLE

    category = rel.rsplit("/", 1)[0] if "/" in rel else ""
    return _normalise_entry(
        {
            "name": name,
            "file": rel,
            "category": category,
            "description": description.encode("utf-8", "replace").decode("utf-8"),
            "inputs": _derive_inputs(data),
            "backends": [],
        }
    )


def _derive_description(text: str, data: dict[str, Any]) -> str:
    """Leading comment block first, then the first prompt template."""
    comment = _leading_comment(text)
    if comment:
        return comment

    interface = data.get("interface")
    if isinstance(interface, dict):
        described = interface.get("description")
        if isinstance(described, str) and described.strip():
            return described.strip()

    effects = data.get("effects")
    for effect in effects if isinstance(effects, list) else []:
        if not isinstance(effect, dict):
            continue
        template = effect.get("template")
        if isinstance(template, str) and template.strip():
            return _first_line(template)
    return ""


def _leading_comment(text: str) -> str:
    """First non-empty line of the file's opening `#` comment block."""
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if not stripped.startswith("#"):
            return ""
        body = stripped.lstrip("#").strip()
        if body:
            return body
    return ""


def _first_line(value: str) -> str:
    for line in value.splitlines():
        if line.strip():
            return line.strip()
    return ""


def _derive_inputs(data: dict[str, Any]) -> dict[str, Any]:
    interface = data.get("interface")
    if not isinstance(interface, dict):
        return {}
    inputs = interface.get("inputs")
    if not isinstance(inputs, dict):
        return {}
    try:  # A listing can be asked for as JSON, and YAML has dates and circles.
        shown = json.dumps(inputs, default=str, ensure_ascii=False).encode("utf-8", "replace")
        return cast(dict[str, Any], json.loads(shown))
    except (TypeError, ValueError, RecursionError):
        return {}


# ── registry ─────────────────────────────────────────────────────────────────


@dataclass(frozen=True)
class Resolution:
    """The winning entry for a reference, plus any sources it also matched."""

    entry: Entry
    ambiguous_sources: list[str] = field(default_factory=list)

    @property
    def path(self) -> Path | None:
        return self.entry.path

    @property
    def is_ambiguous(self) -> bool:
        return bool(self.ambiguous_sources)

    def ambiguity_warning(self, ref: str) -> str:
        others = ", ".join(f"{s}:{self.entry.name}" for s in self.ambiguous_sources)
        return (
            f"{ref!r} matched multiple sources; using "
            f"{self.entry.qualified_name} (also in: {others}). "
            "Qualify the name to be explicit."
        )


class LibraryRegistry:
    """Ordered collection of library sources. Order *is* precedence."""

    def __init__(self, sources: list[LibrarySource]) -> None:
        self.sources = sources

    # -- construction -------------------------------------------------------

    @classmethod
    def from_config(cls, cfg: CircuitryConfig | None = None) -> LibraryRegistry:
        """Build from `runtime.library.sources`, defaulting to curation-only."""
        raw_sources = _configured_sources(cfg)
        return cls([_build_source(spec, index) for index, spec in enumerate(raw_sources)])

    @classmethod
    def from_runtime(cls, runtime: dict[str, Any] | None = None) -> LibraryRegistry:
        """Build from a bare `runtime` mapping rather than a `CircuitryConfig`.

        The core runtime only ever carries the resolved `runtime` dict (see
        `effective_settings`), so this is the entry point `use ref:` resolution
        and static cycle detection use.
        """
        return cls.from_config(CircuitryConfig(runtime=dict(runtime or {})))

    @classmethod
    def default(cls) -> LibraryRegistry:
        return cls([CurationSource()])

    # -- queries ------------------------------------------------------------

    @property
    def source_names(self) -> list[str]:
        return [s.name for s in self.sources]

    @property
    def is_multi_source(self) -> bool:
        """True when more than one source is configured.

        `cof list` only grows a Source column (and `--json` a `source` key) in
        this case, so the zero-config output stays exactly as it was.
        """
        return len(self.sources) > 1

    def get_source(self, name: str) -> LibrarySource | None:
        for source in self.sources:
            if source.name == name:
                return source
        return None

    def is_refreshable(self, name: str) -> bool:
        """True when `refresh()` on this source would actually fetch something.

        Local sources (curation, folder) are always current, so offering to
        refresh them is noise; only a source that declares `REFRESHABLE` gets
        a refresh affordance in the UI.
        """
        return bool(getattr(self.get_source(name), "REFRESHABLE", False))

    @property
    def refreshable_names(self) -> list[str]:
        """Names of the sources worth running `refresh()` against."""
        return [s.name for s in self.sources if getattr(s, "REFRESHABLE", False)]

    def provenance(self, name: str) -> dict[str, str]:
        """Where a source's entries came from, as ordered `label -> value` pairs.

        Duck-typed on purpose: a source that has nothing to say simply omits
        `provenance()` and gets an empty mapping, and a test double only has
        to implement the one method to be rendered like the real thing.
        """
        provenance = getattr(self.get_source(name), "provenance", None)
        if not callable(provenance):
            return {}
        raw = provenance()
        if not isinstance(raw, dict):
            return {}
        return {str(key): str(value) for key, value in raw.items() if value not in (None, "")}

    def list_entries(self, *, source: str | None = None) -> list[Entry]:
        """Aggregate entries across sources, in source precedence order."""
        entries: list[Entry] = []
        for candidate in self.sources:
            if source is not None and candidate.name != source:
                continue
            entries.extend(candidate.list_entries())
        return entries

    def split_ref(self, ref: str) -> tuple[str | None, str]:
        """Split `"<source>:<name>"` when the prefix names a configured source.

        Anything else (including Windows paths and URLs) comes back unqualified,
        so a stray colon can never be mistaken for a source qualifier.
        """
        if ":" not in ref:
            return (None, ref)
        prefix, _, rest = ref.partition(":")
        if prefix in self.source_names and rest:
            return (prefix, rest)
        return (None, ref)

    def resolve(self, ref: str) -> Resolution | None:
        """Resolve a bare or source-qualified reference to a `Resolution`."""
        source_name, bare = self.split_ref(ref)

        matches: list[Entry] = []
        for source in self.sources:
            if source_name is not None and source.name != source_name:
                continue
            entry = self._resolve_in(source, bare)
            if entry is not None:
                matches.append(entry)

        if not matches:
            return None
        return Resolution(entry=matches[0], ambiguous_sources=[e.source for e in matches[1:]])

    def find_entry(self, ref: str) -> Entry | None:
        resolution = self.resolve(ref)
        return resolution.entry if resolution is not None else None

    def leads_out(self, path: Path) -> bool:
        """Whether what a source has at *path* is a link to a file that is in
        none of the libraries. (What a remote source fetched has no links.)"""
        from ..core.prompt_files import in_its_folder
        from .document_consent import is_bundled

        folders = [getattr(source, "root", None) for source in self.sources]
        roots = [document_path(Path(folder)) for folder in folders if folder is not None]
        try:
            file = real_path(in_its_folder(path), only_in=roots)
        except NotFollowed:
            return True
        return not (
            any(path_is_inside(file, root) for root in roots)
            or is_bundled(file)
            or self.is_cache_path(file)
        )

    def without_links_out(self, came_in: Path) -> LibraryRegistry:
        """These libraries for a document that came in the folder *came_in*
        and may not read the user's files. A link to one of those isn't there,
        whether it leads anywhere or not: or the document could tell which
        files the user has, by the entry that it gets. Nor is a manifest that is
        such a link, by the names that it gives."""

        def is_the_users(path: Path) -> bool:
            return self._is_the_users(path, came_in)

        return LibraryRegistry(
            [
                FolderSource(source.name, source.path, hides=is_the_users)
                if isinstance(source, FolderSource)
                else source
                for source in self.sources
            ]
        )

    def _is_the_users(self, path: Path, came_in: Path) -> bool:
        """Whether what a source has at *path* is a link to one of the user's
        files, for a document that came in the folder *came_in*. It says nothing
        of whether there is one."""
        from ..core.prompt_files import in_its_folder, leads_into

        return self.leads_out(path) and not leads_into(in_its_folder(path), came_in)

    def leads_to_the_users(self, ref: str, came_in: Path) -> bool:
        """Whether the place that *ref* has in these libraries, for a document
        that came in the folder *came_in*, is a link to one of the user's files,
        or its name can come from such a one (a folder's ``manifest.json``). What
        is at the end of the link, if anything, makes no difference."""

        def is_the_users(path: Path) -> bool:
            return self._is_the_users(path, came_in)

        source_name, bare = self.split_ref(ref)
        for source in self.sources:
            if source_name is not None and source.name != source_name:
                continue
            if isinstance(source, FolderSource):
                if is_the_users(source.manifest_path):
                    return True
                place = source.place_of(bare, counts=is_the_users)
                if place is not None:
                    return is_the_users(place)
            elif source.resolve(bare) is not None:
                return False
        return False

    def is_cache_path(self, path: Path) -> bool:
        """Whether *path*, resolved (symlinks followed), lies inside some
        refreshable source's cache directory — e.g. the local copy a
        ``github`` source keeps its fetched subtree in.

        Naming that path directly (instead of the source's name) is naming
        the exact same fetched content: a ``folder``/``curation`` source is
        already on the user's own disk or bundled with Circuitry, so only a
        ``REFRESHABLE`` source's cache counts (#337).

        Compares directory *identity* (``st_dev``/``st_ino``), not path
        strings. Following the symlinks (``document_path``) does not fix letter
        case or macOS firmlinks (``/System/Volumes/Data/...``), so a string
        comparison would let a case-altered or firmlinked path to the exact
        same cache directory skip the gate on a case-insensitive filesystem
        (macOS's default).
        """
        try:
            resolved = document_path(path)
        except OSError:
            return False

        ancestor_stats: list[os.stat_result] = []
        for candidate in (resolved, *resolved.parents):
            try:
                ancestor_stats.append(candidate.stat())
            except OSError:
                continue
        if not ancestor_stats:
            return False

        candidate_dirs: list[Path] = []
        for source in self.sources:
            if not getattr(source, "REFRESHABLE", False):
                continue
            cache_dir = getattr(source, "cache_dir", None)
            if cache_dir is not None:
                candidate_dirs.append(Path(cache_dir))

        # Independent of which sources this run's resolved config happens to
        # list: a one-off `-c` config, a project config the caller's working
        # directory doesn't pick up, or a `github` source since removed from
        # config must not un-gate a file it already fetched. Every `github`
        # source shares one cache root.
        from .github_source import default_cache_root

        candidate_dirs.append(default_cache_root())

        for cache_dir in candidate_dirs:
            try:
                cache_stat = cache_dir.stat()
            except OSError:
                continue
            if any(
                (st.st_dev, st.st_ino) == (cache_stat.st_dev, cache_stat.st_ino)
                for st in ancestor_stats
            ):
                return True
        return False

    def cached_tree_root(self, path: Path) -> Path | None:
        """The one commit-pinned subtree *path* was actually fetched into —
        narrower than :meth:`is_cache_path`'s "inside some cache directory
        somewhere" (issue #396).

        A `github` source's own ``entries_dir`` (``cache_dir/<sha>``) is
        exactly the confinement root ``core.library_ref``/``core.use.
        UseRuntime._confinement_root_for`` already give a ``ref:`` child
        pinned to that same source — reused here rather than re-derived, so
        a `cof run <library-name>`/cache-path run gets the identical root a
        `ref:` child of it would. ``None`` when *path* does not resolve
        inside any currently configured, already-fetched `github` source's
        own tree (a removed/unconfigured source still makes
        :meth:`is_cache_path` true via the shared ``default_cache_root()``
        fallback, but there is no specific per-commit root left to name —
        callers fall back to the document's own directory, never to a wider
        project search, so this stays fail-closed either way).
        """
        try:
            resolved = document_path(path)
        except OSError:
            return None
        for source in self.sources:
            if not getattr(source, "REFRESHABLE", False):
                continue
            entries_dir = getattr(source, "entries_dir", None)
            if entries_dir is None:
                continue
            try:
                entries_resolved = document_path(Path(entries_dir))
            except OSError:
                continue
            if resolved == entries_resolved or entries_resolved in resolved.parents:
                return entries_resolved
        return None

    def notices(self, *, source: str | None = None) -> list[str]:
        """User-facing hints from sources that cannot serve entries yet."""
        out: list[str] = []
        for candidate in self.sources:
            if source is not None and candidate.name != source:
                continue
            notice = getattr(candidate, "notice", None)
            if not callable(notice):
                continue
            message = notice()
            if message:
                out.append(str(message))
        return out

    def refresh(self, *, source: str | None = None) -> list[RefreshResult]:
        """Refresh every source (or one), returning a result per source.

        Local sources have nothing to fetch and report `skipped`; only remote
        sources do network work, and they do it *only* here.
        """
        results: list[RefreshResult] = []
        for candidate in self.sources:
            if source is not None and candidate.name != source:
                continue
            refresh = getattr(candidate, "refresh", None)
            if not callable(refresh):
                results.append(
                    RefreshResult(source=candidate.name, status="skipped", detail="not refreshable")
                )
                continue
            outcome = refresh()
            if isinstance(outcome, RefreshResult):
                results.append(outcome)
            else:
                results.append(
                    RefreshResult(
                        source=candidate.name,
                        status="skipped",
                        detail="local source — nothing to fetch",
                    )
                )
        return results

    # -- internals ----------------------------------------------------------

    def _resolve_in(self, source: LibrarySource, bare: str) -> Entry | None:
        """Resolve within one source, preferring a listed entry for metadata."""
        path = source.resolve(bare)
        if path is None:
            return None
        for entry in source.list_entries():
            if entry.path is not None and entry.path == path:
                return entry
        # Resolvable but unlisted (e.g. the curation filesystem-walk fallback):
        # synthesise a minimal entry so callers still get a path and a source.
        return Entry(
            name=bare,
            category="",
            metadata={"name": bare, "file": path.name, "description": "", "category": "", "backends": [], "inputs": []},
            source=source.name,
            path=path,
        )


def confinement_root_for_document(
    document_path: Path,
    document_dir: Path,
    *,
    library_registry: LibraryRegistry,
    is_cache_path: bool,
    remote_library_source: bool = False,
) -> Path:
    """The `{file: ...}` confinement root for *document_path*, shared by
    every surface that compiles it: ``cli.runtime_shim.run()``/``validate()``
    and the TUI's own check (issue #396).

    A document named by a path inside some `github` source's own cache
    (*is_cache_path*), or resolved from one by bare library name
    (*remote_library_source*), must stay confined to *that fetched tree* —
    never ``core.prompt_files.default_project_root``'s ordinary
    nearest-config-file search, which would walk straight out of the cache
    and into whatever project config an ancestor of the cache directory
    happens to carry (``$HOME``, a custom ``XDG_CACHE_HOME``), widening
    confinement past the one commit this run actually trusts. Falls back to
    *document_dir* itself, never to the wider search, when the specific
    per-commit root can't be identified (an unconfigured/removed source
    still makes *is_cache_path* true via the shared cache-root fallback) —
    fail-closed either way.
    """
    from ..core.prompt_files import default_project_root

    if is_cache_path or remote_library_source:
        cached_root = library_registry.cached_tree_root(document_path)
        return cached_root if cached_root is not None else document_dir
    return default_project_root(document_dir)


def library_root(path: Path, *, runtime: dict[str, Any] | None) -> Path:
    """The folder that the library document at *path* came in. A file it names
    there is its own; any other is one of the user's.

    That is the tree a remote source fetched at one commit, or the document's
    own directory where that isn't known (a ``cof run-library`` asset). An
    entry of a source on the user's disk came in that source's folder, or in
    the whole project around it when that is wider, which is as far as the
    entry's own ``{file: ...}`` may reach. What it is asked about goes by this,
    so a config file that is a link counts wherever it leads.
    """
    from ..core.prompt_files import default_project_root

    registry = LibraryRegistry.from_runtime(runtime)
    document = document_path(path)
    if registry.is_cache_path(document):
        return registry.cached_tree_root(document) or document.parent
    roots = [getattr(source, "root", None) for source in registry.sources]
    folders = [document_path(root) for root in roots if root is not None]
    around = [folder for folder in folders if path_is_inside(document, folder)]
    if not around:
        return document.parent
    innermost = max(around, key=lambda root: len(root.parts))
    project = default_project_root(document.parent, links_count=True)
    return project if path_is_inside(innermost, project) else innermost


def cached_library_root(path: Path, *, runtime: dict[str, Any] | None) -> Path | None:
    """:func:`library_root` of a document in the library cache, which is
    somebody else's by whatever name it is opened; ``None`` for any other."""
    if LibraryRegistry.from_runtime(runtime).is_cache_path(path):
        return library_root(path, runtime=runtime)
    return None


def child_confinement_root(
    document_dir: Path, *, runtime: dict[str, Any] | None, came_in: Path | None = None
) -> Path:
    """:func:`confinement_root_for_document` for a document in *document_dir*
    that a ``use`` effect named by its path. What a library fetched stays
    inside that, however it is reached, and what a library document brings
    along stays inside the folder they both came in (*came_in*, its
    :func:`library_root`).
    """
    if came_in is not None and path_is_inside(document_dir, came_in):
        return came_in
    registry = LibraryRegistry.from_runtime(runtime)
    return confinement_root_for_document(
        document_dir,
        document_dir,
        library_registry=registry,
        is_cache_path=registry.is_cache_path(document_dir),
    )


def _configured_sources(cfg: CircuitryConfig | None) -> list[dict[str, Any]]:
    if cfg is None:
        return list(DEFAULT_SOURCES)
    library = (cfg.runtime or {}).get("library")
    if not isinstance(library, dict):
        return list(DEFAULT_SOURCES)
    sources = library.get("sources")
    if sources is None:
        return list(DEFAULT_SOURCES)
    if not isinstance(sources, list) or not sources:
        raise LibrarySourceError(
            "runtime.library.sources must be a non-empty list of source objects."
        )
    out: list[dict[str, Any]] = []
    for spec in sources:
        if not isinstance(spec, dict):
            raise LibrarySourceError(
                f"runtime.library.sources entries must be objects; got {type(spec).__name__}."
            )
        out.append(spec)
    return out


def _build_source(spec: dict[str, Any], index: int) -> LibrarySource:
    source_type = str(spec.get("type") or "").strip().lower()
    if not source_type:
        raise LibrarySourceError(
            f"runtime.library.sources[{index}] is missing required field 'type'."
        )

    if source_type == "curation":
        return CurationSource(name=str(spec.get("name") or CURATION_SOURCE_NAME))

    if source_type == "folder":
        raw_path = str(spec.get("path") or "").strip()
        if not raw_path:
            raise LibrarySourceError(
                f"runtime.library.sources[{index}] (folder) requires a 'path'."
            )
        path = Path(raw_path).expanduser()
        name = str(spec.get("name") or "").strip() or (path.name or "folder")
        return FolderSource(name=name, path=path)

    if source_type == "github":
        return _build_github_source(spec, index)

    raise LibrarySourceError(
        f"Unknown library source type: {source_type!r}. "
        "Supported types: curation, folder, github."
    )


def _build_github_source(spec: dict[str, Any], index: int) -> LibrarySource:
    # Imported here so `library_sources` stays import-cycle-free: the GitHub
    # source depends on FolderSource for reading its cache.
    from .github_source import DEFAULT_REF, GitHubSource

    repo = str(spec.get("repo") or "").strip().strip("/")
    if not repo:
        raise LibrarySourceError(
            f"runtime.library.sources[{index}] (github) requires a 'repo' as 'owner/name'."
        )
    if repo.count("/") != 1 or not all(part for part in repo.split("/")):
        raise LibrarySourceError(
            f"runtime.library.sources[{index}] (github) 'repo' must be 'owner/name'; "
            f"got {repo!r}."
        )

    name = str(spec.get("name") or "").strip() or repo.split("/")[1]
    cache_dir = spec.get("cache_dir")
    return GitHubSource(
        name=name,
        repo=repo,
        ref=str(spec.get("ref") or DEFAULT_REF).strip(),
        path=str(spec.get("path") or "").strip(),
        token_env=str(spec.get("token_env") or "").strip() or None,
        cache_root=Path(str(cache_dir)).expanduser() if cache_dir else None,
        api_base=str(spec.get("api_base") or "").strip() or "https://api.github.com",
    )


def build_registry(
    *, config_path: Path | None = None, cfg: CircuitryConfig | None = None
) -> LibraryRegistry:
    """Convenience constructor used by the CLI commands."""
    if cfg is None:
        from .config import resolve_config

        cfg = resolve_config(explicit_path=config_path)
    return LibraryRegistry.from_config(cfg)
