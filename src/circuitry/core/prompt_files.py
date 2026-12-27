"""``{file: <path>}`` prompt sources, and the project they must stay inside (#396).

A declared prompt, a ``prompt``/``yield`` effect's ``template``, or a message's
``content`` may name a file instead of carrying its text inline. The file is
read once, when the document is loaded and compiled — never mid-run — and its
text is used exactly as inline text would be.

Confinement: the path is resolved against the directory of the document that
names it, then (after symlinks are resolved) must stay inside *that
document's project* — the directory of the nearest ``circuitry.config.json``/
``config.json`` at or above the document (see
:func:`circuitry.cli.config.DEFAULT_CONFIG_FILENAMES`, duplicated here rather
than imported so this module, like the rest of ``core/``, never imports
``cli/`` at module scope), or the document's own directory when there is
none. A library document (``use: ref:``, ``cof run-library``) resolves the
same way but is confined to its source's own tree instead — the caller passes
that tree's root as *confinement_root* directly, skipping the config-file
walk documented here.

A document with no file of its own — generated at run time (a reflector or
decomposition plan, a ``use: inline`` child), or with no file at all (stdin,
an SDK string) — has no *document_dir* to resolve against, so ``file:`` is a
compile error for it; see ``core.prompt_compose`` for where that is raised.

``{file: {from: <state path>}, within: <dir>}`` (#578) is the run-time
counterpart, for a ``prompt`` effect's ``template`` and a message's
``content``, and the ``agent`` tool's ``params.prompt`` (#591): the path is
read from state and the file when the effect dispatches, never when the
document loads. See :class:`DispatchFileSource`.
"""

from __future__ import annotations

import errno
import hashlib
import os
import re
import sys
from collections import deque
from collections.abc import Collection, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .finding import in_field, in_step

#: Mirrors ``circuitry.cli.config.DEFAULT_CONFIG_FILENAMES`` — see module
#: docstring for why this isn't imported.
_CONFIG_FILENAMES = ("circuitry.config.json", "config.json")

#: A prompt file larger than this is rejected at ``cof check``/compile time,
#: and a dispatch-time ``file: {from: ...}`` file at the effect's dispatch.
MAX_PROMPT_FILE_BYTES = 1024 * 1024

_NO_FILE_OF_ITS_OWN = (
    "{field}: 'file:' cannot be used here — this document has no "
    "file of its own (it was generated at run time, or has no "
    "path: stdin, an SDK string, a 'use: inline' child)."
)

#: ``within: {from: input.<name>}``'s path: one name under ``input``.
_WITHIN_INPUT_PATH = re.compile(r"input\.[^.\s{}]+")


class PromptFileError(ValueError):
    """A ``{file: <path>}`` prompt source could not be used, named by field."""


#: A per-run cache of path -> bytes already read from disk, shared by every
#: caller in one load/consent/compile cycle (#405): the consent digest, the
#: document loader and the actual compile step must all see the exact same
#: bytes for a given file, so each one is read from disk at most once. The
#: caller that owns a cycle's lifetime builds the dict and threads it through
#: every call below; ``None`` (the default everywhere) disables caching
#: entirely -- a plain, uncached read, exactly like before this existed.
#: Never carried on ``runtime_config``, or any other value that outlives
#: one load/digest/compile cycle: a cache shared across two separate
#: cycles (a consent decision made from one dispatch's bytes, reused by a
#: later, separate dispatch) would let a gate's decision quietly go stale
#: (#405). Each cycle's own owner -- a run's top-level load/gate/compile,
#: one ``use`` dispatch, ``cof trust``, ``cof check``, a ``--resume``
#: change check together with the run it starts -- builds its own dict
#: and threads it through every call in that one cycle, then lets it go.
FileReadCache = dict[Path, bytes]


def read_file_cached(path: Path, file_cache: FileReadCache | None) -> bytes:
    """*path*'s bytes: from *file_cache* if already read there this cycle,
    else a fresh read, recorded in *file_cache* (when given) for the next
    caller in the same cycle to reuse instead of touching disk again.
    """
    if file_cache is not None:
        cached = file_cache.get(path)
        if cached is not None:
            return cached
    data = path.read_bytes()
    if file_cache is not None:
        file_cache[path] = data
    return data


def _decode_prompt_text(data: bytes) -> str:
    """*data* as ``Path.read_text(encoding="utf-8")`` would decode it:
    UTF-8, then universal-newline translated (``\\r\\n``/``\\r`` -> ``\\n``)
    -- text-mode semantics, applied uniformly whether *data* came from a
    fresh read or a :data:`FileReadCache` hit.
    """
    text = data.decode("utf-8")
    return text.replace("\r\n", "\n").replace("\r", "\n")


class NotFollowed(RuntimeError):
    """:func:`real_path` didn't get to the end. What *so_far* leads to isn't
    known, so nothing is opened because of where that is."""

    def __init__(self, so_far: Path, why: str) -> None:
        super().__init__(why)
        self.so_far = so_far


#: As many links as one path may lead through. (Linux follows as many, macOS 32.)
_MAX_LINKS = 40


def real_path(path: str | os.PathLike[str], *, only_in: Collection[Path] = ()) -> Path:
    """Where *path* leads, with every link in it followed, whether there is
    anything or not. To check where a file is, and then to open that. Raises
    :class:`NotFollowed` where a link can't be.

    *only_in*: the folders that a path somebody else wrote may lead into. It
    stops at a ``..`` out of any other, unless that is above one of them:
    ``../there/../lib/x.yml`` is a file only where ``there`` is a folder, so
    what is found by it would tell. For the same reason it stops at a link that
    is in none of them. Only a link in one of them that has a whole path goes
    through any link on its way, up to its own end: how the user gets to their
    folder is in it.

    ``Path.resolve`` won't do for it. Where links go in a circle, Python before
    3.13 returns what it hasn't followed: ``circle/../link`` comes out as
    ``link``, which looks like a file in that folder and can lead anywhere. And
    since 3.13 it takes a link that can't be read for a file, though macOS opens
    what is behind one.
    """
    if os.name == "nt":  # It has rules of its own, and neither problem.
        return Path(path).resolve(strict=False)
    names = deque(_names_in(path))
    real = "/" if os.path.isabs(path) else os.path.realpath(os.getcwd())
    links = 0
    by_whole_path, after_it = False, 0
    while names:
        name = names.popleft()
        if len(names) < after_it:
            by_whole_path = False
        if name == "..":
            if only_in and not any(_is_around(Path(real), root) for root in only_in):
                raise NotFollowed(Path(real, name, *names), "it leads through another folder")
            real = os.path.dirname(real)
            continue
        here = os.path.join(real, name)
        try:
            target = os.readlink(here)
        except OSError as exc:
            if os.path.islink(here):
                raise NotFollowed(Path(here, *names), exc.strerror or str(exc)) from exc
            real = here  # It is no link, or isn't there.
            continue
        links += 1
        if links > _MAX_LINKS:
            raise NotFollowed(Path(here, *names), os.strerror(errno.ELOOP))
        if any(_is_around(Path(here), root) for root in only_in):
            by_whole_path, after_it = os.path.isabs(target), len(names)
        elif only_in and not by_whole_path:
            raise NotFollowed(Path(here, *names), "it leads through another folder")
        if os.path.isabs(target):
            real = "/"
        names.extendleft(reversed(_names_in(target)))
    return Path(real)


def followed(path: str | os.PathLike[str]) -> Path:
    """:func:`real_path`, or as far as that got: to compare, not to open."""
    try:
        return real_path(path)
    except NotFollowed as exc:
        return exc.so_far


def leads_into(path: str | os.PathLike[str], root: Path) -> bool:
    """Whether *path*, followed to its end, is in the folder *root*, which is
    already resolved, and doesn't get there through another one or its link."""
    try:
        return path_is_inside(real_path(path, only_in=(root,)), root)
    except NotFollowed:
        return False


def document_path(path: Path) -> Path:
    """Where the document at *path* is, links followed. macOS opens what is
    behind a link that can't be read, too, and says itself where that is: for a
    document, such a link is like any other. (``Path.resolve`` stops there
    before Python 3.13, and takes the link for a file since.)"""
    try:
        return real_path(path)
    except NotFollowed as exc:
        return _as_opened(path) or exc.so_far


def document_folder(path: Path) -> Path:
    """The folder that the document at *path* is in, where its own paths lead
    from."""
    return document_path(path).parent


def _as_opened(path: Path) -> Path | None:
    """The path that macOS has for what it opens at *path*."""
    if sys.platform != "darwin":
        return None
    import fcntl

    try:
        opened = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        name = fcntl.fcntl(opened, fcntl.F_GETPATH, bytes(1024))
    except OSError:
        return None
    finally:
        os.close(opened)
    return Path(os.fsdecode(name.rstrip(b"\0")))


def in_its_folder(entry: Path) -> Path:
    """*entry* with the folder it is in followed, but not itself: how the user
    wrote that folder in their settings is no concern of the library's."""
    return followed(entry.parent) / entry.name


def _is_around(folder: Path, root: Path) -> bool:
    return path_is_inside(folder, root) or path_is_inside(root, folder)


def _names_in(path: str | os.PathLike[str]) -> list[str]:
    return [name for name in os.fspath(path).split("/") if name not in ("", ".")]


def path_is_inside(path: Path, root: Path) -> bool:
    """True when *path* is *root* itself or lies under it; both already resolved."""
    return path == root or path.is_relative_to(root)


def default_project_root(document_dir: Path, *, links_count: bool = False) -> Path:
    """The confinement ceiling for *document_dir*'s own ``file:`` references.

    Walks upward from *document_dir* for the nearest directory holding a
    ``circuitry.config.json``/``config.json``; falls back to *document_dir*
    itself when none is found anywhere above it. *links_count*: a link of that
    name is one wherever it leads, so that nothing depends on what is there.
    """
    current = document_dir
    while True:
        for name in _CONFIG_FILENAMES:
            config = current / name
            # (`os.path`: `Path.is_file` raises for a link into a closed folder.)
            if os.path.isfile(config) or (links_count and os.path.islink(config)):
                return current
        if current.parent == current:
            return document_dir
        current = current.parent


def resolve_prompt_file_path(
    path_str: str,
    *,
    document_dir: Path,
    confinement_root: Path | None,
    field: str,
) -> Path:
    """The resolved, confined filesystem path a ``{file: <path_str>}`` names.

    *path_str* is resolved against *document_dir* (never *confinement_root*
    itself — ``../shared/x.md`` is a sibling of the document, not of the
    project root), then checked, after symlinks are resolved, against
    *confinement_root*. Raises :class:`PromptFileError`, naming *field*, for
    an absolute path, a ``{{ }}`` template tag, or a path that escapes the
    project — existence/readability is :func:`resolve_prompt_file`'s own
    concern, once it has a path to read. ``None`` for *confinement_root*
    leaves the last check out: for naming the file, never for reading it into
    a run.
    """
    if not isinstance(path_str, str) or not path_str.strip():
        raise PromptFileError(f"{field}: 'file' must be a non-empty string path.")
    if "{{" in path_str or "}}" in path_str:
        raise PromptFileError(
            f"{field}: 'file' must be a literal path — it cannot contain a "
            f"template tag: {path_str!r}."
        )
    raw = Path(path_str)
    if raw.is_absolute():
        raise PromptFileError(
            f"{field}: 'file' must be a relative path, got absolute path "
            f"{path_str!r}."
        )

    candidate = document_dir / raw
    root = None
    try:
        if confinement_root is not None:
            root = real_path(confinement_root)
        resolved = _followed_in(root, candidate)
    except (OSError, ValueError, NotFollowed) as exc:  # ValueError: a NUL in the name.
        raise PromptFileError(f"{field}: could not resolve 'file' {path_str!r}: {exc}") from exc
    if root is not None and not path_is_inside(resolved, root):
        raise PromptFileError(
            f"{field}: 'file' {path_str!r} resolves outside the project "
            f"({root}) — 'file:' paths must stay inside it."
        )
    return resolved


def _followed_in(root: Path | None, path: str | os.PathLike[str]) -> Path:
    """:func:`real_path` of *path*, which has to be inside *root*. One that has
    left it when a link can't be followed comes back as it is then, so that a
    path to a file of the user's gets the same answer whether that is a link or
    not."""
    try:
        return real_path(path)
    except NotFollowed as exc:
        if root is None or path_is_inside(exc.so_far, root):
            raise
        return exc.so_far


def resolve_prompt_file(
    path_str: str,
    *,
    document_dir: Path,
    confinement_root: Path,
    field: str,
    file_cache: FileReadCache | None = None,
) -> str:
    """Read and return the text of a ``{file: <path_str>}`` prompt source.

    Raises :class:`PromptFileError`, naming *field*, for anything
    :func:`resolve_prompt_file_path` rejects, or a file that is missing,
    unreadable, not UTF-8, or too large. *file_cache*, when given, is the
    single on-disk read this file gets in its whole load/consent/compile
    cycle (#405) — shared with :func:`circuitry.core.prompt_compose.
    document_content_digest`'s own prompt-file walk, so the bytes the
    consent digest hashed are exactly the bytes compilation uses here.

    The existence/regular-file/size checks below run every time, cache hit
    or not — only the actual byte read is ever skipped on a hit. A digest
    walk that primed the cache never validated those (it hashes whatever
    is there, best-effort); skipping them here on a cache hit would let an
    over-limit or no-longer-a-regular-file prompt source through silently
    once something else had already read it this cycle (#405).
    """
    resolved = resolve_prompt_file_path(
        path_str, document_dir=document_dir, confinement_root=confinement_root, field=field
    )

    if not resolved.exists():
        raise PromptFileError(f"{field}: 'file' {path_str!r} does not exist.")
    if not resolved.is_file():
        raise PromptFileError(f"{field}: 'file' {path_str!r} is not a regular file.")
    size = resolved.stat().st_size
    if size > MAX_PROMPT_FILE_BYTES:
        raise PromptFileError(
            f"{field}: 'file' {path_str!r} is {size} bytes, over the "
            f"{MAX_PROMPT_FILE_BYTES}-byte limit for a prompt file."
        )

    cached = file_cache.get(resolved) if file_cache is not None else None
    if cached is None:
        try:
            data = resolved.read_bytes()
        except OSError as exc:
            raise PromptFileError(
                f"{field}: 'file' {path_str!r} could not be read: {exc}"
            ) from exc
        if file_cache is not None:
            file_cache[resolved] = data
    else:
        data = cached

    # The bytes actually used, not just the stat() above: a cache hit's
    # bytes came from an earlier read (the digest walk's own, say) that
    # never checked this limit at all.
    if len(data) > MAX_PROMPT_FILE_BYTES:
        raise PromptFileError(
            f"{field}: 'file' {path_str!r} is {len(data)} bytes, over the "
            f"{MAX_PROMPT_FILE_BYTES}-byte limit for a prompt file."
        )

    try:
        return _decode_prompt_text(data)
    except UnicodeDecodeError as exc:
        raise PromptFileError(f"{field}: 'file' {path_str!r} is not valid UTF-8: {exc}") from exc


def resolve_text_or_file(
    value: object,
    *,
    field: str,
    document_dir: Path | None,
    confinement_root: Path | None,
    file_cache: FileReadCache | None = None,
) -> str:
    """A template/content field's text: *value* itself, or a ``{file: ...}``'s.

    *value* must be a non-empty string, or a mapping with exactly the one key
    ``file`` naming a path. Raises :class:`PromptFileError` for a ``file:``
    source when *document_dir* is ``None`` — this document was generated at
    run time or has no file of its own (see the module docstring) — and for
    any ``file:`` violation :func:`resolve_prompt_file` itself raises.
    *file_cache* is threaded straight through to it.
    """
    with in_step(field, "prompt-file"):
        if isinstance(value, str):
            return value
        if is_dispatch_file(value):
            raise PromptFileError(
                f"{field}: 'file: {{from: <state path>}}' reads a file when the effect "
                "dispatches, and is only for a prompt effect's 'template' and "
                "messages[].content."
            )
        if isinstance(value, dict) and set(value) == {"file"}:
            if document_dir is None or confinement_root is None:
                raise PromptFileError(_NO_FILE_OF_ITS_OWN.format(field=field))
            return resolve_prompt_file(
                value["file"],
                document_dir=document_dir,
                confinement_root=confinement_root,
                field=field,
                file_cache=file_cache,
            )
        raise PromptFileError(f"{field} must be a string or {{file: <path>}}.")


@dataclass(frozen=True)
class DispatchFileSource:
    """A ``template``/``content`` of ``{file: {from: <path>}, within: <dir>}`` (#578).

    *path_from* is the state path holding the file's path. *within* (a literal
    absolute directory) or *within_from* (``input.<name>``) names the directory
    the file must stay inside. *confine_to* is, for a limited document, the
    project the resolved ``within`` itself must stay inside — the same root a
    ``{file: <path>}`` is confined to; ``None`` for a document run by path,
    which can name any directory. Kept as text so a compiled definition dumps
    to JSON.
    """

    path_from: str
    within: str | None = None
    within_from: str | None = None
    confine_to: str | None = None


def is_dispatch_file(value: object) -> bool:
    """True for the ``{file: {from: ...}, ...}`` shape, valid or not."""
    return isinstance(value, Mapping) and isinstance(value.get("file"), Mapping)


def compile_dispatch_file(
    value: Mapping[str, Any],
    *,
    field: str,
    effect_path: str,
    loop_names: frozenset[str],
    document_dir: Path | None,
    confinement_root: Path | None,
    trusted: bool,
) -> DispatchFileSource:
    """Check a ``{file: {from: <path>}, within: <dir>}`` and compile it.

    Raises :class:`PromptFileError`, naming *field*. A document with no file of
    its own (generated at run time) cannot use it, the same compile error
    ``{file: <path>}`` gives. A limited document (*trusted* false) can name a
    literal ``within`` only inside *confinement_root*; a trusted one, run by
    path, can name any directory.
    """
    with in_step(field, "prompt-file"):
        # Imported here: ``state_ns`` has no business at this module's import time.
        from .state_ns import validate_reference_path

        if document_dir is None or confinement_root is None:
            raise PromptFileError(_NO_FILE_OF_ITS_OWN.format(field=field))
        if "within" not in value:
            raise PromptFileError(
                f"{field}: 'within' is required with 'file: {{from: <path>}}' — the "
                "directory the file must stay inside."
            )
        extra = sorted(str(key) for key in value if key not in ("file", "within"))
        if extra:
            raise PromptFileError(
                f"{field}: 'file: {{from: <path>}}' takes only 'file' and 'within'; got {extra}."
            )

        file_ref = value["file"]
        if (
            set(file_ref) != {"from"}
            or not isinstance(file_ref["from"], str)
            or not file_ref["from"].strip()
        ):
            raise PromptFileError(
                f"{field}: 'file' must be a path, or {{from: <state path>}}; got {dict(file_ref)!r}."
            )
        path_from = file_ref["from"].strip()
        try:
            with in_field("file.from"):
                validate_reference_path(
                    path_from,
                    label=f"Prompt {field} file",
                    effect_path=effect_path,
                    loop_names=loop_names,
                )
        except ValueError as exc:
            raise PromptFileError(*exc.args) from exc

        within_raw = value["within"]
        within: str | None = None
        within_from: str | None = None
        if isinstance(within_raw, str):
            if "{{" in within_raw or "}}" in within_raw:
                raise PromptFileError(
                    f"{field}: 'within' must be a literal path — it cannot contain a "
                    f"template tag: {within_raw!r}."
                )
            if not within_raw.strip() or not Path(within_raw).is_absolute():
                raise PromptFileError(
                    f"{field}: 'within' must be an absolute path, or {{from: input.<name>}}; "
                    f"got {within_raw!r}."
                )
            within = within_raw
        elif (
            isinstance(within_raw, Mapping)
            and set(within_raw) == {"from"}
            and isinstance(within_raw["from"], str)
            and _WITHIN_INPUT_PATH.fullmatch(within_raw["from"].strip())
        ):
            within_from = within_raw["from"].strip()
        else:
            raise PromptFileError(
                f"{field}: 'within' must be an absolute path, or {{from: input.<name>}} — "
                f"never an effect's output; got {within_raw!r}."
            )

        confine_to = None if trusted else str(confinement_root)
        if within is not None and confine_to is not None:
            try:
                resolved_root = real_path(confine_to)
                resolved_within = _followed_in(resolved_root, within)
            except (OSError, RuntimeError) as exc:
                raise PromptFileError(
                    f"{field}: could not resolve 'within' {within!r}: {exc}"
                ) from exc
            if not path_is_inside(resolved_within, resolved_root):
                raise PromptFileError(
                    f"{field}: 'within' {within!r} resolves outside the project "
                    f"({resolved_root}) — a limited document's 'within' must stay inside it."
                )
        return DispatchFileSource(
            path_from=path_from,
            within=within,
            within_from=within_from,
            confine_to=confine_to,
        )


@dataclass(frozen=True)
class DispatchFileText:
    """What :func:`read_dispatch_file` read: the text, its ``meta.template_files``
    record, and the resolved ``within`` directory it was read inside."""

    text: str
    record: dict[str, Any]
    within: str


def read_dispatch_file(
    source: DispatchFileSource,
    ctx: Mapping[str, Any],
    *,
    field: str,
    effect_label: str,
) -> DispatchFileText:
    """Read a :class:`DispatchFileSource` against the state *ctx* the effect sees.

    The text is used verbatim: bytes decoded as UTF-8, no newline translation,
    no rendering. Raises :class:`PromptFileError` naming *effect_label*,
    *field* and the path, for each of: a state value that is not a path
    string, a ``within`` that is not an absolute directory (or, for a limited
    document, is outside its project), no such file, not a regular file,
    outside ``within``, unreadable, not UTF-8, larger than
    :data:`MAX_PROMPT_FILE_BYTES`.
    """
    # Imported here: ``core.use`` imports ``core.prompt``, which imports this module.
    from .use import _resolve_reference

    where = f"{effect_label}: {field}"

    def fail(problem: str) -> PromptFileError:
        return PromptFileError(f"{where}: {problem}")

    raw_path = _resolve_reference(ctx, source.path_from)
    if not isinstance(raw_path, str) or not raw_path.strip():
        raise fail(
            f"'file: {{from: {source.path_from}}}' resolved to {raw_path!r}; "
            "expected a file path string."
        )

    if source.within is not None:
        within_raw: Any = source.within
        within_label = repr(source.within)
    else:
        assert source.within_from is not None
        within_raw = _resolve_reference(ctx, source.within_from)
        within_label = f"{{from: {source.within_from}}}"
    if not isinstance(within_raw, str) or not Path(within_raw).is_absolute():
        raise fail(
            f"'within' {within_label} resolved to {within_raw!r}; expected an absolute directory path."
        )
    try:
        project = real_path(source.confine_to) if source.confine_to is not None else None
    except (OSError, RuntimeError) as exc:
        raise fail(f"could not resolve the project directory: {exc}") from exc
    try:
        within_dir = _followed_in(project, within_raw)
    except (OSError, RuntimeError, ValueError) as exc:
        raise fail(f"could not resolve 'within' {within_raw!r}: {exc}") from exc
    if project is not None and not path_is_inside(within_dir, project):
        raise fail(
            f"'within' {within_raw!r} resolves outside the project ({project}) — a "
            "limited document's 'within' must stay inside it."
        )

    try:
        resolved = _followed_in(within_dir, within_dir / raw_path)
    except (OSError, RuntimeError, ValueError) as exc:
        raise fail(f"could not resolve file {raw_path!r}: {exc}") from exc
    if not path_is_inside(resolved, within_dir):
        raise fail(f"file {raw_path!r} resolves outside 'within' ({within_dir}).")

    try:
        if not resolved.exists():
            raise fail(f"file {raw_path!r} does not exist.")
        if not resolved.is_file():
            raise fail(f"file {raw_path!r} is not a regular file.")
        with resolved.open("rb") as handle:
            data = handle.read(MAX_PROMPT_FILE_BYTES + 1)
    except OSError as exc:
        raise fail(f"file {raw_path!r} could not be read: {exc}") from exc
    if len(data) > MAX_PROMPT_FILE_BYTES:
        raise fail(
            f"file {raw_path!r} is over the {MAX_PROMPT_FILE_BYTES}-byte limit for a prompt file."
        )
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise fail(f"file {raw_path!r} is not valid UTF-8: {exc}") from exc
    return DispatchFileText(
        text=text,
        record={
            "field": field,
            "path": str(resolved),
            "sha256": hashlib.sha256(data).hexdigest(),
            "chars": len(text),
        },
        within=str(within_dir),
    )
