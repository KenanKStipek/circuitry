"""Capability consent for a document that did not come from the user's own
disk (#275).

A file a user names by path is trusted like a script they run (#284,
``docs/threat-model.md`` §6) and is never asked about here. But Circuitry
also ships first-class ways to run a document someone else wrote —
``cof run-library`` / ``run_shared_orchestration`` (a fetched shared-library
asset), and a ``use: ref:`` child reached from *any* document, trusted or
not. Before such a document's effects can shell out, evaluate Python, write
or delete a file, or reach the network, the user gets a one-time prompt
naming the capabilities involved; a yes is recorded by the document's own
content digest, in the same store ``cof trust`` uses
(:mod:`circuitry.cli.config_trust`) under a different top-level key, so an
edited document (a changed digest) asks again.

Two call sites install the result as this run's capability ceiling
(:mod:`circuitry.capability_gate`): :func:`enforce_consent`, run once up
front for the whole document (mirrors
:func:`circuitry.cli.allowlist.check_allowlist`'s static walk — the fail-fast
half, with an optional interactive prompt), and
:meth:`circuitry.core.use.UseRuntime._check_capability_consent`, which
re-checks a ``ref:`` child as it loads (covers a ``ref:`` value only known at
render time — the run-time half, never interactive, same split the
allowlist gate makes between :mod:`circuitry.cli.allowlist` and
:mod:`circuitry.allowlist_gate`).
"""

from __future__ import annotations

import hashlib
import json
import os
import shlex
import tempfile
from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from ..core.cycle_check import (
    collect_use_refs,
    iter_own_files,
    iter_use_children,
    resolve_reference,
)
from ..core.prompt_files import path_is_inside
from ..plugins.capabilities import FS_READ
from .allowlist import document_capabilities
from .config_trust import _read_raw_store

#: Top-level key this module's entries live under in the shared trust store
#: (``cof trust``'s ``trusted.json``) — see :func:`_read_raw_store`.
DOCUMENT_CONSENT_KEY = "document_capabilities"
STORE_VERSION = 1

#: A callback the CLI supplies for an interactive run: *(label, capabilities)
#: -> True* to consent, *False* to refuse. ``None`` means never prompt — the
#: non-interactive refusal every surface besides an interactive ``cof run`` /
#: ``cof run-library`` gets (#275's rule 5: MCP, REST, CI, no TTY never ask).
ConsentPrompt = Callable[[str, frozenset[str]], bool]


class DocumentConsentError(ValueError):
    """A document needs capabilities nobody has consented to yet."""


@dataclass(frozen=True)
class DocumentConsentEntry:
    sha256: str
    capabilities: tuple[str, ...]
    consented_at: str


def document_digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _read_entries(store_path: Path) -> dict[str, DocumentConsentEntry]:
    raw = _read_raw_store(store_path)
    section = raw.get(DOCUMENT_CONSENT_KEY)
    if not isinstance(section, dict):
        return {}
    entries: dict[str, DocumentConsentEntry] = {}
    for digest, value in section.items():
        if isinstance(value, dict) and isinstance(value.get("capabilities"), list):
            entries[str(digest)] = DocumentConsentEntry(
                sha256=str(digest),
                capabilities=tuple(sorted(str(c) for c in value["capabilities"])),
                consented_at=str(value.get("consented_at") or ""),
            )
    return entries


def consented_capabilities(digest: str, *, store_path: Path) -> frozenset[str] | None:
    """What *digest* was consented to, or ``None`` if it was never asked about."""
    entry = _read_entries(store_path).get(digest)
    return None if entry is None else frozenset(entry.capabilities)


def record_consent(
    digest: str, capabilities: frozenset[str], *, store_path: Path
) -> DocumentConsentEntry:
    """Record that *digest* may use *capabilities*, replacing any prior entry."""
    store_path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    raw = _read_raw_store(store_path)
    section = raw.get(DOCUMENT_CONSENT_KEY)
    section = dict(section) if isinstance(section, dict) else {}
    entry = DocumentConsentEntry(
        sha256=digest,
        capabilities=tuple(sorted(capabilities)),
        consented_at=datetime.now(timezone.utc).replace(microsecond=0).isoformat(),
    )
    section[digest] = {
        "capabilities": list(entry.capabilities),
        "consented_at": entry.consented_at,
    }
    raw[DOCUMENT_CONSENT_KEY] = section
    raw.setdefault("version", STORE_VERSION)
    fd, tmp_name = tempfile.mkstemp(
        dir=store_path.parent, prefix=".trusted.", suffix=".tmp"
    )
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(json.dumps(raw, indent=2) + "\n")
        os.replace(tmp_name, store_path)
    except BaseException:
        Path(tmp_name).unlink(missing_ok=True)
        raise
    return entry


def consent_digest(
    path: Path,
    orch: dict[str, Any],
    *,
    confinement_root: Path | None,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> str:
    """What consent for the document at *path* is recorded under: its own
    content digest (:func:`~circuitry.core.prompt_compose.
    document_content_digest`), and that of every file it brings along
    (:func:`~circuitry.core.cycle_check.iter_own_files`).

    Such a file is the document's own content, so what was approved covers
    it as it was: one that changes, appears or goes away asks again. A
    document that brings none keeps the digest of its own bytes.
    """
    from ..core.prompt_compose import document_content_digest
    from .library_sources import child_confinement_root

    own = document_content_digest(
        path, orch, confinement_root=confinement_root, file_cache=file_cache
    )
    base = path.resolve().parent
    brought: list[tuple[str, str]] = []
    for file, child in iter_own_files(
        orch, root_path=path, runtime=runtime, file_cache=file_cache
    ):
        try:
            label = Path(os.path.relpath(file, base)).as_posix()
        except ValueError:  # another drive (Windows)
            label = str(file)
        # The boundary the run gives it (`UseRuntime._confinement_root_for`),
        # so that every file it can read there is hashed here.
        inside = confinement_root is not None and confinement_root in file.parents
        digest = document_content_digest(
            file,
            child,
            confinement_root=(
                confinement_root
                if inside
                else child_confinement_root(file.parent, runtime=runtime)
            ),
            file_cache=file_cache,
        )
        brought.append((label, digest))
    if not brought:
        return own
    hasher = hashlib.sha256(own.encode("ascii"))
    for label, digest in sorted(brought):
        name = label.encode("utf-8")
        hasher.update(len(name).to_bytes(8, "big"))
        hasher.update(name)
        hasher.update(digest.encode("ascii"))
    return hasher.hexdigest()


def document_consent_digest(
    path: Path,
    orch: dict[str, Any],
    *,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> str:
    """:func:`consent_digest` for a document named by its path: the one
    ``cof trust`` records and a run of the same file looks up."""
    from .library_sources import LibraryRegistry, confinement_root_for_document

    registry = LibraryRegistry.from_runtime(runtime)
    return consent_digest(
        path,
        orch,
        confinement_root=confinement_root_for_document(
            path,
            path.resolve().parent,
            library_registry=registry,
            is_cache_path=registry.is_cache_path(path),
        ),
        runtime=runtime,
        file_cache=file_cache,
    )


def library_root(path: Path, runtime: dict[str, Any] | None) -> Path:
    """The folder that the document at *path* came in, taking it to come from
    a library: what a run installs as ``core.use.LIBRARY_ROOT_KEY``."""
    from .library_sources import LibraryRegistry, confinement_root_for_document

    registry = LibraryRegistry.from_runtime(runtime)
    return confinement_root_for_document(
        path,
        path.resolve().parent,
        library_registry=registry,
        is_cache_path=registry.is_cache_path(path),
        remote_library_source=True,
    ).resolve()


def required_capabilities(
    orch: dict[str, Any],
    *,
    root_path: Path | None,
    runtime: dict[str, Any] | None,
    came_in: Path | None = None,
) -> frozenset[str]:
    """Every capability *orch* and its statically reachable ``use`` children
    (``ref:``/``path:``/``inline:`` alike) need — the "compiled document
    including use children" #275's design asks for. Mirrors
    :func:`circuitry.cli.allowlist.check_allowlist`'s own traversal.

    *came_in* is a library document's own folder (:func:`library_root`): a
    ``use: path:`` to a file outside it reads one of the user's, ``fs-read``.
    """
    required = set(document_capabilities(orch))
    if (
        came_in is not None
        and root_path is not None
        and not all(
            path_is_inside(file, came_in)
            for file, _child in iter_own_files(orch, root_path=root_path, runtime=runtime)
        )
    ):
        required.add(FS_READ)
    for _label, child in iter_use_children(orch, root_path=root_path, runtime=runtime):
        required |= document_capabilities(child)
    return frozenset(required)


@dataclass(frozen=True)
class RefChildRequirement:
    """One ``use: ref:`` child reachable from a document, and what it needs.

    *label* and *digest* identify the child itself (its own resolved path and
    content hash) — consent for a ``ref:`` child is recorded independently of
    whatever document pulled it in, so the same library entry used from two
    different parents is asked about once.
    """

    label: str
    path: Path
    digest: str
    required: frozenset[str]


def ref_child_requirements(
    orch: dict[str, Any],
    *,
    root_path: Path | None,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[RefChildRequirement]:
    """Every ``use: ref:`` child statically reachable from *orch*, and every
    ``orchestration:`` one that the library resolves, which is the same thing
    under the field's older name.

    Walks ``path:``/``inline:`` edges transparently (that content is the
    same document's own, not gated) and stops recursing at each ``ref:``
    edge, which gets its own :class:`RefChildRequirement` computed over its
    *own* whole reachable subtree (so a ref child that itself pulls in
    further children is still fully covered).

    *file_cache*, when given, is this one pre-scan's own cache (#405): every
    child this walk loads and every digest it hashes for one, across this
    whole call, come from the same bytes. It is never carried into the
    later dispatch that actually runs a consented ``ref:`` child --
    ``core.use.UseRuntime`` builds its own cache for that, by design
    (#405's own per-dispatch rule), and re-checks consent there too
    (``core.use`` around its own capability-gate call) rather than trusting
    this pre-scan's verdict unconditionally.
    """
    from ..core.library_ref import LibraryRefError, build_registry, resolve_ref
    from .library_sources import child_confinement_root
    from .orchestration_loader import load_orchestration_file

    registry = build_registry(runtime)
    seen: set[str] = set()
    out: list[RefChildRequirement] = []

    def visit(node: dict[str, Any], parent_dir: Path | None) -> None:
        for kind, value in collect_use_refs(node):
            # A `ref:` edge is resolved through `resolve_ref` directly, not
            # the plain-Path `resolve_reference` helper, to also get the
            # library pin's `cache_path` -- the confinement root a `{file:
            # ...}` prompt source in a remote (github) ref child must stay
            # inside, exactly the rule `core.use.UseRuntime._confinement_root_for`
            # gives it at run time (#396); the digest the two must agree on
            # depends on it.
            on_disk = None
            if kind != "ref":
                on_disk = resolve_reference(
                    kind,
                    value,
                    parent_dir=parent_dir,
                    registry=registry,
                    allow_library_fallback=False,
                )
            from_library = on_disk is None
            resolved: Path
            came_in: Path | None = None
            if on_disk is not None:
                resolved = on_disk
                confinement_root = child_confinement_root(resolved.parent, runtime=runtime)
            else:
                try:
                    resolved_ref = resolve_ref(value, registry=registry)
                except LibraryRefError:
                    continue
                if resolved_ref is None:
                    continue
                resolved = resolved_ref.path.resolve()
                if resolved_ref.cache_path:
                    came_in = Path(str(resolved_ref.cache_path)).resolve()
                confinement_root = came_in or child_confinement_root(
                    resolved.parent, runtime=runtime
                )
            key = str(resolved)
            if key in seen:
                continue
            seen.add(key)
            try:
                child_orch = load_orchestration_file(resolved, file_cache=file_cache)
            except Exception:
                # Unreadable or malformed -- the run's own load of this same
                # child (`UseRuntime._load_child_orch`) reports it properly,
                # respecting that child's own `on_error`/`validate:`; this
                # static pre-scan just has nothing to add from it.
                continue
            if from_library:
                out.append(
                    RefChildRequirement(
                        label=key,
                        path=resolved,
                        digest=consent_digest(
                            resolved,
                            child_orch,
                            confinement_root=confinement_root,
                            runtime=runtime,
                            file_cache=file_cache,
                        ),
                        required=required_capabilities(
                            child_orch,
                            root_path=resolved,
                            runtime=runtime,
                            came_in=came_in,
                        ),
                    )
                )
                continue
            # A path: edge stays this document's own content -- keep walking
            # through it for a ref: child nested further in.
            visit(child_orch, resolved.parent)

    visit(orch, root_path.parent if root_path is not None else None)
    return out


def refusal_message(label: str, missing: frozenset[str]) -> str:
    names = ", ".join(sorted(missing))
    return (
        f"'{label}' needs capabilities nobody has consented to: {names}. "
        f"Run `cof trust {shlex.quote(label)}` to review and approve it, or "
        f"pass `--allow-capabilities {','.join(sorted(missing))}` for a scripted/CI run."
    )


def resolve_consent(
    label: str,
    digest: str,
    required: frozenset[str],
    *,
    store_path: Path,
    allow_capabilities: frozenset[str] | None,
    prompt: ConsentPrompt | None,
) -> frozenset[str]:
    """Ensure *required* is consented for *digest*, prompting or raising as
    needed, and return the capability set now on record for it (at least
    *required*).

    Raises :class:`DocumentConsentError` when *required* is not already
    consented, not covered by *allow_capabilities*, and either no *prompt*
    was given (a non-interactive run) or the user declined.
    """
    consented = consented_capabilities(digest, store_path=store_path) or frozenset()
    allowed_override = allow_capabilities or frozenset()
    missing = required - consented - allowed_override
    if not missing:
        return consented | allowed_override
    if prompt is None:
        raise DocumentConsentError(refusal_message(label, missing))
    if not prompt(label, required):
        raise DocumentConsentError(
            f"Not consented: '{label}' was not approved to use "
            f"{', '.join(sorted(required))}; nothing ran."
        )
    recorded = record_consent(digest, consented | required, store_path=store_path)
    return frozenset(recorded.capabilities)


def enforce_consent(
    *,
    orch: dict[str, Any],
    orchestration_path: Path,
    gate_whole_document: bool,
    runtime: dict[str, Any] | None,
    store_path: Path,
    allow_capabilities: frozenset[str] | None,
    prompt: ConsentPrompt | None,
    file_cache: dict[Path, bytes] | None = None,
) -> frozenset[str] | None:
    """The capability consent gate for one run, called once before it starts.

    *gate_whole_document* is True only for a document that itself did not
    come from the user's disk — today, a ``cof fetch``/``cof run-library``
    asset (``RunRequest.shared_library_metadata is not None``); False (a
    path-run or plain library-name document) skips straight to the ``ref:``
    children, which are independently in scope regardless of the parent's
    own trust.

    *file_cache*, when given, is this gate's own cache (#405): hashing the
    document and every ``ref:`` child here all come from the same bytes,
    across this one call -- and, for the document itself, the exact same
    bytes the caller's own later ``compile_orchestration`` call then
    compiles (the caller threads the identical dict through both). A
    ``ref:`` child's own bytes, read here only to compute its digest, are
    never reused anywhere else: ``compile_orchestration`` never recurses
    into a ``ref:`` child at all (that happens only at the child's own
    later dispatch), and ``core.use.UseRuntime`` builds its own cache for
    that dispatch rather than reusing this one, re-checking consent there
    too.

    Returns the capability ceiling to install for this run
    (:func:`circuitry.capability_gate.install_capability_ceiling`): the
    whole-document consent when *gate_whole_document*, else ``None``
    (unrestricted at top level — a path-run document's own effects are
    never gated, per #284).
    """
    ceiling: frozenset[str] | None = None
    if gate_whole_document:
        required = required_capabilities(
            orch,
            root_path=orchestration_path,
            runtime=runtime,
            came_in=library_root(orchestration_path, runtime),
        )
        if required:
            # The document's own bytes, those of every `{file: ...}` prompt
            # source it references, and of every file it brings along: when
            # any of them changed, it is asked about again.
            digest = document_consent_digest(
                orchestration_path, orch, runtime=runtime, file_cache=file_cache
            )
            ceiling = resolve_consent(
                str(orchestration_path),
                digest,
                required,
                store_path=store_path,
                allow_capabilities=allow_capabilities,
                prompt=prompt,
            )
        else:
            ceiling = allow_capabilities or frozenset()

    for child in ref_child_requirements(
        orch, root_path=orchestration_path, runtime=runtime, file_cache=file_cache
    ):
        if not child.required:
            continue
        resolve_consent(
            child.label,
            child.digest,
            child.required,
            store_path=store_path,
            allow_capabilities=allow_capabilities,
            prompt=prompt,
        )

    return ceiling
