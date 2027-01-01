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

One yes covers one document with all that it uses, as it was then
(:func:`approval_for`): prompt files, files named by a path, library entries
of its own, profiles beside it.

Two call sites install the result as this run's capability ceiling
(:mod:`circuitry.capability_gate`): :func:`enforce_consent`, run once up
front for the whole document (mirrors
:func:`circuitry.cli.allowlist.check_allowlist`'s static walk — the fail-fast
half, with an optional interactive prompt), and
:meth:`circuitry.core.use.UseRuntime._limits_of_child`, which
re-checks every child as it loads (covers one that only a template names —
the run-time half, never interactive, same split the
allowlist gate makes between :mod:`circuitry.cli.allowlist` and
:mod:`circuitry.allowlist_gate`).
"""

from __future__ import annotations

import hashlib
import json
import os
import shlex
import tempfile
from collections.abc import Callable, Collection, Iterable, Mapping
from dataclasses import dataclass, field
from datetime import datetime, timezone
from itertools import chain
from pathlib import Path
from typing import Any

from ..core.cycle_check import (
    Child,
    iter_use_children,
    load_orch,
    names_the_users_file,
    uses,
)
from ..core.document_text import Document, DocumentText
from ..core.prompt_files import document_folder, document_path, path_is_inside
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


@dataclass(frozen=True)
class Approval:
    """What consent for one document is about: the document and all it uses,
    as they are now."""

    #: What the consent is recorded under.
    digest: str
    #: The same where the document is the one that is run: a profile that came
    #: with it can apply then, so those count too.
    as_root: str
    #: It and each file it uses: resolved path -> :func:`file_digest`. A run
    #: compares each with what it finds when it gets there
    #: (:data:`circuitry.capability_gate.APPROVED_FILES_KEY`).
    files: dict[str, str]


def approval_for(
    path: Path,
    orch: dict[str, Any],
    *,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> Approval:
    """What a yes to the document at *path* covers: the one ``cof trust``
    records and a run looks up.

    That is the document, every file it uses by ``use: path:``, and every
    library entry it uses, with all that those use in turn. A changed one can
    change what the document does with what it may do, so when any of them
    changes, appears or goes away, the document is asked about again. One that
    uses nothing keeps the digest of its own bytes.
    """
    return _approve(path, orch, runtime=runtime, file_cache=file_cache, known={}, nested=False)


def _approval_now(
    path: Path,
    orch: dict[str, Any],
    *,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None,
) -> Approval | None:
    """:func:`approval_for` before a run; ``None`` where a file that the
    document uses can't be read. No yes is about that one, and the answer is no
    other than where the file isn't there."""
    try:
        return approval_for(path, orch, runtime=runtime, file_cache=file_cache)
    except OSError:
        return None


def _approve(
    path: Path,
    orch: dict[str, Any],
    *,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None,
    known: dict[Path, Approval],
    nested: bool,
) -> Approval:
    """:func:`approval_for`. *known* holds the entries worked out so far, each
    once; *nested* says that this is one of them."""
    from ..core.library_ref import build_registry
    from ..core.prompt_compose import relative_label
    from .library_sources import library_root

    root = document_path(path)
    folder = root.parent
    came_in = library_root(path, runtime=runtime)
    registry = build_registry(runtime)
    files: dict[Path, str] = {}
    used: list[tuple[str, ...]] = []

    def visit(file: Path, orch: dict[str, Any], named: Path) -> None:
        label = relative_label(folder, file)
        files[file] = (
            _bundled(file)
            if nested and is_bundled(file)
            else file_digest(named, orch, came_in=came_in, file_cache=file_cache)
        )
        if file == root:
            # Until it is worked out, for what leads back here.
            known[root] = Approval(_digest_of("a cycle", files[root]), "", {})
        used.append(("file", label, files[file]))
        for value, found in uses(
            orch, folder=file.parent, came_in=came_in, registry=registry, runtime=runtime
        ):
            if found is None:
                continue
            if not found.is_entry:
                if found.path not in files:
                    visit(found.path, load_orch(found.named, file_cache=file_cache), found.named)
                continue
            entry = known.get(found.path) or _approve(
                found.named,
                load_orch(found.named, file_cache=file_cache),
                runtime=runtime,
                file_cache=file_cache,
                known=known,
                nested=True,
            )
            used.append(("entry", label, value, entry.digest))
            entry_files.update(entry.files)

    entry_files: dict[str, str] = {}
    visit(root, orch, path)
    digest = files[root] if len(used) == 1 else _digest_of("document", *chain(*sorted(set(used))))
    profiles = [] if nested else _profiles_of(path, file_cache=file_cache)
    known[root] = Approval(
        digest=digest,
        as_root=_digest_of("with profiles", digest, *profiles) if profiles else digest,
        files={**entry_files, **{str(file): each for file, each in files.items()}},
    )
    return known[root]


def _bundled(file: Path) -> str:
    """What a file of Circuitry's own library counts as inside another
    document's approval: which one it is, not what this version has in it."""
    from ..core.prompt_compose import relative_label
    from .registry import _curation_dir

    return f"bundled {relative_label(document_path(_curation_dir()), file)}"


def is_bundled(path: Path) -> bool:
    """Whether the file at *path*, resolved, is one of Circuitry's own library:
    a part of the program, which nobody is asked about once more when a
    document uses it."""
    from .registry import _curation_dir

    return path_is_inside(path, document_path(_curation_dir()))


def _profiles_of(path: Path, *, file_cache: dict[Path, bytes] | None) -> list[str]:
    """Name and content digest of every profile that came with the document."""
    from ..core.prompt_files import read_file_cached
    from .profiles import profiles_beside

    out: list[str] = []
    for file in sorted(profiles_beside(path)):
        try:
            data = read_file_cached(file, file_cache)
        except OSError:  # nor can a run read it
            continue
        out += [file.name, document_digest(data)]
    return out


def not_found(
    orch: dict[str, Any],
    *,
    path: Path,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[str]:
    """What the document at *path* names by a plain ``ref:`` or path, itself
    or in something it uses, and what isn't there to count (a library that
    only the run's own config names, a file that a step writes first)."""
    from ..core.library_ref import build_registry
    from .library_sources import library_root

    registry = build_registry(runtime)
    came_in = library_root(path, runtime=runtime)
    children = iter_use_children(
        orch, root_path=path, came_in=came_in, runtime=runtime, file_cache=file_cache
    )
    missing = {
        value
        for document, folder, root in _files_of(orch, path, came_in, children)
        for value, found in uses(
            document, folder=folder, came_in=root, registry=registry, runtime=runtime
        )
        if found is None and "{{" not in value
    }
    return sorted(missing)


def _files_of(
    orch: dict[str, Any], path: Path, came_in: Path, children: Iterable[Child]
) -> list[tuple[dict[str, Any], Path, Path]]:
    """A library's document at *path* and each of *children* that is a file:
    its text, the folder its own paths lead from, and the one it came in."""
    return [(orch, document_folder(path), came_in)] + [
        (child.orch, child.folder, child.came_in)
        for child in children
        if child.path is not None and child.folder is not None and child.came_in is not None
    ]


def file_digest(
    path: Path,
    orch: dict[str, Any],
    *,
    came_in: Path,
    file_cache: dict[Path, bytes] | None = None,
) -> str:
    """One file of a library's document as consent sees it: its bytes, the
    text of each prompt file it names, and which file each ``use: path:`` in
    it leads to. *path* is the name it is opened by, whose suffix says what
    format it is read as; *came_in* the folder the document came in.

    By name, because a link can lead somewhere else tomorrow. A prompt file
    counts wherever it is, so that ``cof trust`` and a run get the same
    whatever the settings and the folder either was started with; a run still
    refuses one outside the document's own folder. No document is shown this
    digest: it could tell what is in such a file.
    """
    from ..core.prompt_compose import (
        iter_referenced_prompt_file_refs,
        prompt_file_bytes,
        relative_label,
    )
    from ..core.prompt_files import (
        PromptFileError,
        read_file_cached,
        resolve_prompt_file_path,
    )

    data = read_file_cached(path, file_cache)
    folder = document_folder(path)
    leads_to: list[str | bytes] = []
    suffix = path.suffix.lower()
    if suffix not in (".yml", ".yaml"):
        # The same bytes can say something else in another format.
        leads_to += ["format", suffix]
    for ref in sorted(set(iter_referenced_prompt_file_refs(orch))):
        try:
            file = resolve_prompt_file_path(
                ref, document_dir=folder, confinement_root=None, field="file"
            )
        except PromptFileError:
            continue
        text = prompt_file_bytes(file, file_cache)
        if text is not None:
            leads_to += ["prompt", ref, text]
    own = uses(orch, folder=folder, came_in=came_in)
    for value, target in sorted((value, found.path) for value, found in set(own) if found):
        leads_to += ["use", value, relative_label(folder, target)]
    return _digest_of("file", data, *leads_to) if leads_to else document_digest(data)


def _digest_of(*parts: str | bytes) -> str:
    """SHA-256 of *parts*, each behind its own length, so that nothing can
    move from one into the next unseen. It starts with a byte that no
    document can have, as they are UTF-8: this is never the digest of a
    document's bytes alone."""
    hasher = hashlib.sha256(b"\xff")
    for part in parts:
        data = part.encode("utf-8", "surrogatepass") if isinstance(part, str) else part
        hasher.update(len(data).to_bytes(8, "big"))
        hasher.update(data)
    return hasher.hexdigest()


def required_capabilities(
    orch: dict[str, Any],
    *,
    root_path: Path | None,
    runtime: dict[str, Any] | None,
    of_library: bool = False,
    file_cache: dict[Path, bytes] | None = None,
) -> frozenset[str]:
    """Every capability *orch* and its statically reachable ``use`` children
    (``ref:``/``path:``/``inline:`` alike) need — the "compiled document
    including use children" #275's design asks for. Mirrors
    :func:`circuitry.cli.allowlist.check_allowlist`'s own traversal.

    *of_library*: a library's document asks here for itself, so a ``use:
    path:`` to a file outside the folder it came in
    (:func:`~circuitry.cli.library_sources.library_root`) reads one of the
    user's, ``fs-read``, and so does a library entry that is a link to one. It
    is the same where nothing is there: a document that ran only then would know
    that.
    """
    from ..core.library_ref import build_registry
    from ..plugins.capabilities import FS_READ
    from .library_sources import library_root

    required = set(document_capabilities(orch))
    registry = build_registry(runtime)
    came_in = None
    if of_library and root_path is not None:
        came_in = library_root(root_path, runtime=runtime)
    children = iter_use_children(
        orch, root_path=root_path, came_in=came_in, runtime=runtime, registry=registry,
        file_cache=file_cache,
    )  # fmt: skip
    for child in children:
        required |= document_capabilities(child.orch)
        if child.outside:
            required.add(FS_READ)
    files = []
    if came_in is not None and root_path is not None and FS_READ not in required:
        files = _files_of(orch, root_path, came_in, children)
    if any(
        names_the_users_file(each, folder=at, came_in=root, registry=registry)
        for each, at, root in files
    ):
        required.add(FS_READ)
    return frozenset(required)


@dataclass(frozen=True)
class RefChildRequirement:
    """One library entry that the user's own document uses, and what it needs.

    *label* and *digest* identify the child itself (its own path and
    :attr:`Approval.digest`, ``None`` where a file that it uses can't be read)
    — consent for it is recorded independently of whatever document pulled it in,
    so the same library entry used from two different parents is asked about once.
    """

    label: str
    path: Path
    digest: str | None
    required: frozenset[str]


def ref_child_requirements(
    orch: dict[str, Any],
    *,
    root_path: Document | None,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[RefChildRequirement]:
    """Every library entry that the user's own document *orch* uses: a ``use:
    ref:`` child, an ``orchestration:`` one that the library resolves, which is
    the same thing under the field's older name, and a file in the library
    cache that is named by its path (#337: the same fetched content, whatever
    string names it).

    Walks ``path:``/``inline:`` edges transparently (that content is the
    same document's own, not gated) and stops at each library entry: a yes to
    it covers what it uses in turn (:func:`approval_for`), so that is part of
    its own :class:`RefChildRequirement`.

    *file_cache*, when given, is this one pre-scan's own cache (#405): every
    child this walk loads and every digest it hashes for one, across this
    whole call, come from the same bytes. It is never carried into the
    later dispatch that actually runs a consented ``ref:`` child --
    ``core.use.UseRuntime`` builds its own cache for that, by design
    (#405's own per-dispatch rule), and re-checks consent there too
    (``core.use`` around its own capability-gate call) rather than trusting
    this pre-scan's verdict unconditionally.
    """
    children = iter_use_children(
        orch, root_path=root_path, runtime=runtime, into_entries=False, file_cache=file_cache
    )
    found = (
        requirement_of(child.named, runtime=runtime, file_cache=file_cache)
        for child in children
        if child.is_entry and child.named is not None
    )
    return [child for child in found if child is not None]


def requirement_of(
    path: Path, *, runtime: dict[str, Any] | None, file_cache: dict[Path, bytes] | None = None
) -> RefChildRequirement | None:
    """What the library entry at *path* needs."""
    from .orchestration_loader import load_orchestration_file

    try:
        entry = load_orchestration_file(path, file_cache=file_cache)
    except Exception:
        # Unreadable or malformed -- the run's own load of this same
        # child (`UseRuntime._load_child_orch`) reports it properly,
        # respecting that child's own `on_error`/`validate:`; this
        # static pre-scan just has nothing to add from it.
        return None
    approval = _approval_now(path, entry, runtime=runtime, file_cache=file_cache)
    return RefChildRequirement(
        label=str(path),
        path=path,
        digest=approval.digest if approval is not None else None,
        required=required_capabilities(
            entry, root_path=path, runtime=runtime, of_library=True, file_cache=file_cache
        ),
    )


@dataclass(frozen=True)
class EarlierRun:
    """A run that was put aside, as far as the one that goes on with it has to know what
    its ``--allow-capabilities`` gave."""

    capabilities: frozenset[str]
    #: The documents that were asked about then (:func:`_noted`), as they were.
    documents: Mapping[str, str]
    #: Library entries that it had begun, and that have changed since. Only a template can
    #: name one, and nothing else finds it before the run gets there.
    changed: Collection[Path]
    #: What goes on with it.
    command: str

    def gave(self, noted: tuple[str, str] | None) -> frozenset[str]:
        """What it gave to the document that is *noted* so now."""
        is_the_same = noted is not None and self.documents.get(noted[0]) == noted[1]
        return self.capabilities if is_the_same else frozenset()


def _noted(path: Path, digest: str | None) -> tuple[str, str] | None:
    """How a run that is put aside says which document was asked about. One of Circuitry's
    own library is called the same by both engines, and is a part of the program."""
    if is_bundled(path):
        return _bundled(document_path(path)), ""
    return None if digest is None else (str(path), digest)


def refusal_message(
    label: str,
    missing: frozenset[str],
    *,
    given: frozenset[str] = frozenset(),
    goes_on: str | None = None,
) -> str:
    """*goes_on* is what goes on with a run that was put aside, which was *given* something
    just now that it still needs."""
    names = ", ".join(sorted(missing))
    option = f"--allow-capabilities {','.join(sorted(missing | given))}"
    return (
        f"'{label}' needs capabilities nobody has consented to: {names}. "
        f"Run `cof trust {shlex.quote(label)}` to review and approve it, or "
        + (f"pass `{option}` for a scripted/CI run." if goes_on is None else f"go on with `{goes_on} {option}`.")
    )


def resolve_consent(
    label: str,
    digest: str | None,
    required: frozenset[str],
    *,
    store_path: Path,
    allow_capabilities: frozenset[str] | None,
    prompt: ConsentPrompt | None,
    also_for: Iterable[str] = (),
    earlier: EarlierRun | None = None,
) -> frozenset[str]:
    """Ensure *required* is consented for *digest*, prompting or raising as
    needed, and return the capability set now on record for it (at least
    *required*). A yes is recorded for *also_for* too. Without a *digest* there
    is nothing to record one under, and nobody is asked. What an *earlier* run was given
    counts as long as the document is the same.

    Raises :class:`DocumentConsentError` when *required* is not already
    consented, not covered by *allow_capabilities*, and either no *prompt*
    was given (a non-interactive run) or the user declined.
    """
    consented = None
    if digest is not None:
        consented = consented_capabilities(digest, store_path=store_path)
    consented = consented or frozenset()
    given_now = allowed_override = allow_capabilities or frozenset()
    if earlier is not None:
        allowed_override |= earlier.gave(_noted(Path(label), digest))
    missing = required - consented - allowed_override
    if not missing:
        return consented | allowed_override
    if prompt is None or digest is None:
        goes_on = earlier.command if earlier is not None else None
        raise DocumentConsentError(refusal_message(label, missing, given=given_now, goes_on=goes_on))
    if not prompt(label, required):
        raise DocumentConsentError(
            f"Not consented: '{label}' was not approved to use "
            f"{', '.join(sorted(required))}; nothing ran."
        )
    recorded = _record_yes([*also_for, digest], required, store_path=store_path)
    return frozenset(recorded.capabilities) | allowed_override


def _record_yes(
    digests: Iterable[str], capabilities: frozenset[str], *, store_path: Path
) -> DocumentConsentEntry:
    """Record that each of *digests* may use *capabilities* too, and return
    the last one's entry."""
    for digest in dict.fromkeys(digests):
        known = consented_capabilities(digest, store_path=store_path) or frozenset()
        entry = record_consent(digest, known | capabilities, store_path=store_path)
    return entry


@dataclass(frozen=True)
class Granted:
    """What one run's document may do."""

    #: The capabilities it may use, or ``None`` for the user's own document,
    #: which may use any.
    ceiling: frozenset[str] | None
    #: The files it uses, as approved (:attr:`Approval.files`).
    files: dict[str, str]
    #: What ``--allow-capabilities`` gives to any other document, now or to the earlier run.
    allowed: frozenset[str] = frozenset()
    #: The documents that were asked about, for a run that goes on with this one.
    documents: dict[str, str] = field(default_factory=dict)


def enforce_consent(
    *,
    orch: dict[str, Any],
    orchestration_path: Document,
    gate_whole_document: bool,
    runtime: dict[str, Any] | None,
    store_path: Path,
    allow_capabilities: frozenset[str] | None,
    prompt: ConsentPrompt | None,
    file_cache: dict[Path, bytes] | None = None,
    earlier: EarlierRun | None = None,
) -> Granted:
    """The capability consent gate for one run, called once before it starts.

    *gate_whole_document* is True only for a document that itself did not
    come from the user's disk — today, a ``cof fetch``/``cof run-library``
    asset (``RunRequest.shared_library_metadata is not None``); False (a
    path-run or plain library-name document) skips straight to the library
    entries it uses, which are independently in scope regardless of the
    parent's own trust. Never for a text that stands for a document: it is the
    user's own.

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

    *earlier* is the run that this one goes on with after a restart.

    Returns what to install for this run (:func:`circuitry.capability_gate.
    install_capability_ceiling`): the whole-document consent when
    *gate_whole_document*, else no ceiling (unrestricted at top level — a
    path-run document's own effects are never gated, per #284).
    """
    allowed = allow_capabilities or frozenset()
    if gate_whole_document and not isinstance(orchestration_path, DocumentText):
        approval = None
        required = required_capabilities(
            orch,
            root_path=orchestration_path,
            runtime=runtime,
            of_library=True,
            file_cache=file_cache,
        )
        if required or allowed or earlier is not None:
            approval = _approval_now(
                orchestration_path, orch, runtime=runtime, file_cache=file_cache
            )
        noted = _noted(orchestration_path, approval.as_root if approval is not None else None)
        documents = dict([noted]) if noted is not None else {}
        if earlier is not None:
            allowed |= earlier.gave(noted)
        if required:
            ceiling = resolve_consent(
                str(orchestration_path),
                approval.as_root if approval is not None else None,
                required,
                store_path=store_path,
                allow_capabilities=allow_capabilities,
                prompt=prompt,
                also_for=[approval.digest] if approval is not None else [],
                earlier=earlier,
            )
            files = approval.files if approval is not None else {}
            return Granted(ceiling=ceiling, files=files, allowed=allowed, documents=documents)
        return Granted(ceiling=allowed, files={}, allowed=allowed, documents=documents)

    children = ref_child_requirements(
        orch, root_path=orchestration_path, runtime=runtime, file_cache=file_cache
    )
    documents = {}
    if earlier is not None:
        known = {document_path(child.path) for child in children}
        begun = [path for path in earlier.changed if document_path(path) not in known]
        found = (requirement_of(path, runtime=runtime, file_cache=file_cache) for path in begun)
        children += [child for child in found if child is not None]
        allowed |= earlier.capabilities
    for child in children:
        if not child.required:
            continue
        documents.update([noted] if (noted := _noted(child.path, child.digest)) else [])
        resolve_consent(
            child.label,
            child.digest,
            child.required,
            store_path=store_path,
            allow_capabilities=allow_capabilities,
            prompt=prompt,
            earlier=earlier,
        )

    return Granted(ceiling=None, files={}, allowed=allowed, documents=documents)
