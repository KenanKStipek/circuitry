"""GitHub library source — publish orchestrations by PR, consume from a cache.

A `github` source points at a subtree of a GitHub repository:

```json
{
  "type": "github",
  "repo": "owner/name",
  "ref": "main",
  "path": "library/",
  "name": "hub",
  "token_env": "GITHUB_TOKEN"
}
```

The network is touched **only** by `refresh()`. Everything else — `cof list`,
`cof info`, `cof run`, `cof eject` — reads the on-disk cache at
`~/.cache/circuitry/library/<source>/<sha>/…`, so the CLI is fully usable
offline and never surprises a run with a silent fetch. An unfetched source is
simply an empty source that carries a "run `cof library refresh`" notice.

`refresh()` resolves `ref` → commit SHA, and re-downloads only when that SHA
differs from the cached one. The cache directory is named after the SHA, which
is what makes a refresh atomic-ish: the new tree is materialised beside the old
one and only becomes live when the index file is rewritten.

Auth is by environment variable *name* (`token_env`) — the config, the cache
index, and every serialised state file therefore hold the name, never the
secret. Public repositories work with no token at all.

Fetching uses the REST contents API over stdlib `urllib`, matching the
convention set by `plugins/http.py` (no `requests` dependency).

`refresh()` walks the subtree for `*.yml`/`*.yaml` orchestrations and the
manifest, then fetches every prompt file one of those documents names with
a `{file: <path>}` — `template`, `messages[].content`, declared `prompts:`
(#837) — even when its own extension isn't `.yml`/`.yaml`, so a document
that names, say, `voice.md` works the same way from a `github` source as it
already does from a `folder` one. A fetched prompt file is never listed as
a library entry — only `*.yml`/`*.yaml` files are. A reference that is
missing from the repository, or that would escape the source's own `path`,
is skipped rather than fetched, reported as a warning in the refresh's own
`detail` rather than failing the whole refresh — the document that names it
then fails at check or run time, same as a local folder source's own
missing file would. Refreshing an unchanged commit still fetches a prompt
file a cached document references but that's missing from the cache, so a
cache made before a document started naming one more file works again
after one refresh, without a full re-download.
"""

from __future__ import annotations

import base64
import http.client
import json
import os
import posixpath
import re
import shutil
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import yaml  # type: ignore[import-untyped]

from .. import http_conventions
from ..core.yaml_load import load_yaml
from .library_sources import (
    FOLDER_SUFFIXES,
    Entry,
    FolderSource,
    LibraryFetchError,
    RefreshResult,
    refresh_command,
)

GITHUB_API_BASE = "https://api.github.com"

#: Files worth caching: orchestrations plus an optional metadata manifest.
MANIFEST_NAME = "manifest.json"

INDEX_NAME = "index.json"

#: The folder of a cached tree, which has the name of its commit, or of one that is
#: being written. Nothing else in a cache is this module's to delete.
_TREE_NAME = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}|\.[0-9a-f]{40,64}\.partial")

DEFAULT_REF = "main"

DEFAULT_TIMEOUT_SECONDS = 30

API_VERSION = "2022-11-28"

USER_AGENT = "circuitry-cof"


def default_cache_root() -> Path:
    """`~/.cache/circuitry/library`, honouring `XDG_CACHE_HOME`.

    `CIRCUITRY_CACHE_DIR` overrides both — it points at the *library* cache
    root directly, which is what tests and sandboxed environments want.
    """
    override = os.environ.get("CIRCUITRY_CACHE_DIR")
    if override:
        return Path(override).expanduser()
    xdg = os.environ.get("XDG_CACHE_HOME")
    base = Path(xdg).expanduser() if xdg else Path.home() / ".cache"
    return base / "circuitry" / "library"


class GitHubSource:
    """A GitHub repository subtree, consumed from a SHA-pinned local cache."""

    #: The one source type where `refresh()` does real work (a network fetch).
    REFRESHABLE = True

    def __init__(
        self,
        *,
        name: str,
        repo: str,
        ref: str = DEFAULT_REF,
        path: str = "",
        token_env: str | None = None,
        cache_root: Path | None = None,
        api_base: str = GITHUB_API_BASE,
        timeout_seconds: int = DEFAULT_TIMEOUT_SECONDS,
    ) -> None:
        self.name = name
        self.repo = repo
        self.ref = ref or DEFAULT_REF
        self.path = path.strip("/")
        self.token_env = token_env or None
        self.api_base = api_base.rstrip("/")
        self.timeout_seconds = timeout_seconds
        self._cache_root = cache_root
        self._folder: FolderSource | None = None
        self._folder_dir: Path | None = None

    # -- cache layout -------------------------------------------------------

    @property
    def cache_root(self) -> Path:
        return self._cache_root if self._cache_root is not None else default_cache_root()

    @property
    def cache_dir(self) -> Path:
        """Per-source cache directory: `<root>/<source name>`."""
        return self.cache_root / _safe_dir_name(self.name)

    @property
    def index_path(self) -> Path:
        return self.cache_dir / INDEX_NAME

    def read_index(self) -> dict[str, Any] | None:
        """The cache index (`sha`, `fetched_at`, …), or None when unfetched."""
        try:
            data = json.loads(self.index_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return None
        return data if isinstance(data, dict) else None

    @property
    def cached_sha(self) -> str | None:
        index = self.read_index()
        if index is None:
            return None
        sha = index.get("sha")
        return str(sha) if sha else None

    @property
    def entries_dir(self) -> Path | None:
        """Directory holding the cached subtree, or None when unfetched."""
        sha = self.cached_sha
        if not sha:
            return None
        candidate = self.cache_dir / sha
        return candidate if candidate.is_dir() else None

    # -- LibrarySource protocol --------------------------------------------

    def list_entries(self) -> list[Entry]:
        """Entries from the cache only — never a network call."""
        folder = self._folder_source()
        if folder is None:
            return []
        return folder.list_entries()

    def resolve(self, ref: str) -> Path | None:
        folder = self._folder_source()
        if folder is None:
            return None
        return folder.resolve(ref)

    def provenance(self) -> dict[str, str]:
        """Repo, ref, pinned SHA and fetch time — everything a reader needs
        to know *which* bytes they are looking at.

        Read from the cache index, so it describes the tree actually on disk
        rather than what the next refresh would produce.
        """
        details: dict[str, str] = {"type": "github", "repo": self.repo, "ref": self.ref}
        if self.path:
            details["path"] = self.path
        index = self.read_index() or {}
        sha = str(index.get("sha") or "")
        if sha:
            details["sha"] = sha
            details["fetched_at"] = str(index.get("fetched_at") or "")
        else:
            details["status"] = "not fetched"
        if self.token_env:
            details["token_env"] = f"${self.token_env}"
        return details

    def notice(self) -> str | None:
        """A user-facing hint when the cache cannot serve this source yet."""
        if self.entries_dir is not None:
            return None
        return (
            f"Library source {self.name!r} ({self.repo}@{self.ref}) has not been "
            f"fetched yet — run `{refresh_command(self.name)}`."
        )

    # -- refresh ------------------------------------------------------------

    def refresh(self) -> RefreshResult:
        """Resolve `ref` → SHA and re-download the subtree when it changed.

        When the SHA is unchanged, the subtree itself is not re-downloaded,
        but the cached tree is still checked for a prompt file a cached
        document references that isn't on disk yet — a cache made before
        #837 — and any that is missing is fetched, so one refresh repairs
        it without a full re-download.
        """
        sha = self._resolve_sha()
        if sha == self.cached_sha and (self.cache_dir / sha).is_dir():
            warnings = self._fill_missing_prompt_files(self.cache_dir / sha, sha=sha)
            detail = f"{self.repo}@{self.ref} already cached"
            if warnings:
                detail += "; " + "; ".join(warnings)
            return RefreshResult(
                source=self.name,
                status="unchanged",
                sha=sha,
                detail=detail,
            )

        files, warnings = self._download_subtree(sha)
        self._write_cache(sha=sha, files=files)
        self._folder = None
        self._folder_dir = None
        detail = f"{len(files)} file(s) from {self.repo}@{self.ref}"
        if warnings:
            detail += "; " + "; ".join(warnings)
        return RefreshResult(
            source=self.name,
            status="updated",
            sha=sha,
            detail=detail,
        )

    # -- internals ----------------------------------------------------------

    def _folder_source(self) -> FolderSource | None:
        """A `FolderSource` over the cached subtree — cached-tree reuse.

        The cache is laid out exactly like a folder source (YAML files plus an
        optional `manifest.json`), so listing, metadata derivation, and name
        matching are the folder source's behaviour verbatim.
        """
        directory = self.entries_dir
        if directory is None:
            self._folder = None
            self._folder_dir = None
            return None
        if self._folder is None or self._folder_dir != directory:
            self._folder = FolderSource(self.name, directory)
            self._folder_dir = directory
        return self._folder

    def _headers(self) -> dict[str, str]:
        headers = {
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": API_VERSION,
            "User-Agent": USER_AGENT,
        }
        token = self._token()
        if token:
            headers["Authorization"] = f"Bearer {token}"
        return headers

    def _token(self) -> str | None:
        if not self.token_env:
            return None
        value = os.environ.get(self.token_env, "").strip()
        return value or None

    def _resolve_sha(self) -> str:
        """`ref` (branch, tag, or SHA) → the commit SHA it currently points at."""
        payload = self._get_json(f"/repos/{self.repo}/commits/{_quote(self.ref)}")
        if isinstance(payload, dict):
            sha = payload.get("sha")
            if isinstance(sha, str) and sha:
                return sha
        raise LibraryFetchError(
            f"Library source {self.name!r}: GitHub did not return a commit SHA for "
            f"{self.repo}@{self.ref}."
        )

    def _download_subtree(self, sha: str) -> tuple[dict[str, bytes], list[str]]:
        """Walk the contents API from `path`, returning `{relpath: bytes}` and
        any warnings from a referenced prompt file this fetch skipped."""
        files: dict[str, bytes] = {}
        item_paths: dict[str, str] = {}
        self._walk(self.path, sha=sha, files=files, item_paths=item_paths)
        if not files:
            where = f"{self.repo}@{sha[:7]}" + (f":{self.path}" if self.path else "")
            raise LibraryFetchError(
                f"Library source {self.name!r}: no orchestrations (*.yml / *.yaml) "
                f"found under {where}. Check the source's 'path'."
            )
        def store_file(prompt_rel: str, blob: bytes) -> None:
            files[prompt_rel] = blob

        yaml_sources = {rel: files[rel] for rel in files if rel.endswith(FOLDER_SUFFIXES)}
        warnings = self._sync_referenced_prompt_files(
            sha=sha,
            yaml_sources=yaml_sources,
            repo_path_of=lambda rel: item_paths[rel],
            has_file=lambda prompt_rel: prompt_rel in files,
            store_file=store_file,
        )
        return files, warnings

    def _walk(
        self, subpath: str, *, sha: str, files: dict[str, bytes], item_paths: dict[str, str]
    ) -> None:
        listing = self._contents(subpath, sha=sha)
        if isinstance(listing, dict):
            # The contents API returns an object (not an array) when `path`
            # names a single file; treat that as a one-file subtree.
            item = listing
            name = str(item.get("name") or "")
            if _is_wanted(name):
                rel = _safe_relative_name(name)
                files[rel] = self._file_bytes(item, sha=sha)
                item_paths[rel] = str(item.get("path") or subpath)
            return

        for item in listing:
            if not isinstance(item, dict):
                continue
            item_type = str(item.get("type") or "")
            item_path = str(item.get("path") or "")
            if item_type == "dir":
                self._walk(item_path, sha=sha, files=files, item_paths=item_paths)
            elif item_type == "file" and _is_wanted(str(item.get("name") or "")):
                rel = _relative_to(self.path, item_path)
                files[rel] = self._file_bytes(item, sha=sha)
                item_paths[rel] = item_path

    def _sync_referenced_prompt_files(
        self,
        *,
        sha: str,
        yaml_sources: dict[str, bytes],
        repo_path_of: Callable[[str], str],
        has_file: Callable[[str], bool],
        store_file: Callable[[str, bytes], None],
    ) -> list[str]:
        """Fetch every ``{file: <path>}`` prompt source one of *yaml_sources*
        names — ``template``, ``messages[].content`` and declared
        ``prompts:`` — that isn't already cached (#837). Uses the exact same
        walk ``core.prompt_compose.document_content_digest`` hashes
        (:func:`circuitry.core.prompt_compose.iter_referenced_prompt_file_refs`),
        so the two can't drift.

        Confined to the source's own tree, exactly like a local document's
        own ``{file: ...}`` references: a relative path is resolved against
        the *referencing* document's own directory inside the cached tree,
        via the identical confinement check a run applies
        (``core.prompt_files.resolve_prompt_file_path``), performed here
        against an empty scratch directory that mirrors the cache's layout
        — no actual disk I/O is needed to validate a path that doesn't exist
        yet. A reference that is missing from the repository, or that would
        escape the source's own tree, is skipped rather than fetched — it is
        reported back as one of this call's warnings, naming the document
        and the reference exactly as written, never a temporary or cache
        path, and does not stop any other document or prompt file from
        syncing. The document that names it then fails at check or run
        time, the same way a local folder source's missing file would.

        *repo_path_of* maps a cached yaml document's relative path to its
        full path in the repository; *has_file*/*store_file* let the caller
        decide where a fetched prompt file's bytes live — an in-memory dict
        being built fresh, or a directory already on disk being repaired.
        """
        from ..core.prompt_compose import iter_referenced_prompt_file_refs
        from ..core.prompt_files import (
            MAX_PROMPT_FILE_BYTES,
            PromptFileError,
            resolve_prompt_file_path,
        )

        if not yaml_sources:
            return []

        warnings: list[str] = []
        with tempfile.TemporaryDirectory(prefix="circuitry-github-source-") as tmp:
            root = Path(tmp).resolve(strict=False)
            for rel, blob in yaml_sources.items():
                try:
                    orch = load_yaml(blob.decode("utf-8"))
                except (UnicodeDecodeError, yaml.YAMLError):
                    continue
                if not isinstance(orch, dict):
                    continue

                document_dir = root / Path(rel).parent
                doc_repo_dir = posixpath.dirname(repo_path_of(rel))
                for ref in iter_referenced_prompt_file_refs(orch):
                    try:
                        resolved = resolve_prompt_file_path(
                            ref, document_dir=document_dir, confinement_root=root, field="file"
                        )
                    except PromptFileError:
                        warnings.append(
                            f"{rel} names prompt file {ref!r}, which is outside this "
                            "source's own path; it was not fetched"
                        )
                        continue
                    prompt_rel = resolved.relative_to(root).as_posix()
                    if has_file(prompt_rel):
                        continue

                    item_path = posixpath.normpath(posixpath.join(doc_repo_dir, ref))
                    try:
                        prompt_blob = self._fetch_prompt_blob(item_path, sha=sha)
                    except LibraryFetchError:
                        warnings.append(
                            f"{rel} names prompt file {ref!r}, which was not found in "
                            "the repository; it was not fetched"
                        )
                        continue
                    if len(prompt_blob) > MAX_PROMPT_FILE_BYTES:
                        raise LibraryFetchError(
                            f"Library source {self.name!r}: prompt file {prompt_rel!r} is "
                            f"{len(prompt_blob)} bytes, over the {MAX_PROMPT_FILE_BYTES}-byte "
                            "limit for a prompt file."
                        )
                    store_file(prompt_rel, prompt_blob)
        return warnings

    def _fill_missing_prompt_files(self, directory: Path, *, sha: str) -> list[str]:
        """Fetch a prompt file a cached document references but that isn't
        on disk yet — a cache made before #837 fetched only the referencing
        document, never the prompt file it names (:meth:`refresh`).
        """
        yaml_sources: dict[str, bytes] = {}
        for candidate in directory.rglob("*"):
            if candidate.is_file() and candidate.name.endswith(FOLDER_SUFFIXES):
                rel = candidate.relative_to(directory).as_posix()
                yaml_sources[rel] = candidate.read_bytes()

        def repo_path_of(rel: str) -> str:
            return posixpath.join(self.path, rel) if self.path else rel

        def has_file(prompt_rel: str) -> bool:
            return (directory / prompt_rel).exists()

        def store_file(prompt_rel: str, blob: bytes) -> None:
            dest = directory / prompt_rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(blob)

        return self._sync_referenced_prompt_files(
            sha=sha,
            yaml_sources=yaml_sources,
            repo_path_of=repo_path_of,
            has_file=has_file,
            store_file=store_file,
        )

    def _fetch_prompt_blob(self, item_path: str, *, sha: str) -> bytes:
        """One prompt file's bytes, fetched by its exact repository path."""
        payload = self._contents(item_path, sha=sha)
        if not isinstance(payload, dict):
            raise LibraryFetchError(
                f"Library source {self.name!r}: prompt file {item_path!r} is a "
                f"directory, not a file, at {self.repo}@{sha[:7]}."
            )
        return self._file_bytes(payload, sha=sha)

    def _contents(self, subpath: str, *, sha: str) -> Any:
        suffix = f"/{_quote_path(subpath)}" if subpath else ""
        return self._get_json(f"/repos/{self.repo}/contents{suffix}?ref={_quote(sha)}")

    def _file_bytes(self, item: dict[str, Any], *, sha: str) -> bytes:
        """Fetch one blob through the contents API (base64-encoded body)."""
        encoded = item.get("content")
        if not isinstance(encoded, str) or not encoded:
            payload = self._contents(str(item.get("path") or ""), sha=sha)
            encoded = payload.get("content") if isinstance(payload, dict) else None
        if not isinstance(encoded, str):
            raise LibraryFetchError(
                f"Library source {self.name!r}: no content returned for "
                f"{item.get('path')!r}."
            )
        try:
            return base64.b64decode(encoded)
        except (ValueError, TypeError) as exc:
            raise LibraryFetchError(
                f"Library source {self.name!r}: could not decode {item.get('path')!r} "
                f"({exc})."
            ) from exc

    def _get_json(self, endpoint: str) -> Any:
        url = f"{self.api_base}{endpoint}"
        # Checked, then its userinfo stripped, before urllib ever sees
        # it (issue #819): `check_url` refuses a malformed port with
        # Circuitry's own redacted text, so `http.client` never gets a
        # chance to raise its own credential-bearing `InvalidURL(
        # "nonnumeric port: 'longsecret'")` for a userinfo with a colon
        # but no port (`http://alice:longsecret/x@127.0.0.1`), which
        # `scrub_embedded_urls` can't find (that exception text has no
        # `scheme://` of its own).
        try:
            http_conventions.check_url(url)
        except ValueError as exc:
            raise LibraryFetchError(f"Library source {self.name!r}: {exc}") from exc
        req = urllib.request.Request(
            http_conventions.strip_request_url_userinfo(url), method="GET"
        )
        for key, value in self._headers().items():
            req.add_header(key, value)

        try:
            with urllib.request.urlopen(req, timeout=self.timeout_seconds) as resp:
                body = resp.read().decode("utf-8", errors="replace")
        except urllib.error.HTTPError as exc:
            raise self._http_error(exc, url) from exc
        except urllib.error.URLError as exc:
            raise LibraryFetchError(
                f"Library source {self.name!r}: could not reach "
                f"{http_conventions.redact_request_url(url)} ({exc.reason}). "
                "The cache is still usable offline; only `cof library refresh` "
                "needs the network."
            ) from exc
        except http.client.HTTPException as exc:
            # Neither a URLError nor an OSError (InvalidURL's own base
            # class): userinfo stripping above should keep this from
            # ever firing on a credential, but a surprising port/host
            # shape could still raise one, so its own text is scrubbed
            # too, defensively (issue #819).
            raise LibraryFetchError(
                f"Library source {self.name!r}: could not reach "
                f"{http_conventions.redact_request_url(url)} "
                f"({http_conventions.scrub_embedded_urls(str(exc))})."
            ) from exc

        try:
            return json.loads(body) if body else None
        except json.JSONDecodeError as exc:
            raise LibraryFetchError(
                f"Library source {self.name!r}: "
                f"{http_conventions.redact_request_url(url)} returned a non-JSON response."
            ) from exc

    def _http_error(self, exc: urllib.error.HTTPError, url: str) -> LibraryFetchError:
        """Turn an HTTP status into something the user can act on."""
        status = int(exc.code)
        headers = {k.lower(): v for k, v in (exc.headers or {}).items()}
        prefix = f"Library source {self.name!r}: "

        if status in (401, 403) and headers.get("x-ratelimit-remaining") == "0":
            reset = _format_reset(headers.get("x-ratelimit-reset"))
            hint = (
                f"Set {self.token_env} in the environment to raise the limit."
                if self.token_env
                else "Add a 'token_env' to this source and export a token to raise the limit."
            )
            when = f" Limit resets at {reset}." if reset else ""
            return LibraryFetchError(
                f"{prefix}GitHub API rate limit exceeded for {self.repo}.{when} {hint}"
            )

        if status == 401:
            return LibraryFetchError(
                f"{prefix}GitHub rejected the credentials for {self.repo} (401). "
                + self._token_hint(invalid=True)
            )

        if status == 403:
            return LibraryFetchError(
                f"{prefix}access to {self.repo} is forbidden (403). "
                + self._token_hint(invalid=False)
            )

        if status == 404:
            target = f"{self.repo}@{self.ref}" + (f":{self.path}" if self.path else "")
            return LibraryFetchError(
                f"{prefix}{target} was not found (404). Check 'repo', 'ref', and "
                "'path' — a private repository also reports 404 when unauthenticated. "
                + self._token_hint(invalid=False)
            )

        return LibraryFetchError(
            f"{prefix}GET {http_conventions.redact_request_url(url)} "
            f"failed with HTTP {status}: {exc.reason}"
        )

    def _token_hint(self, *, invalid: bool) -> str:
        if not self.token_env:
            return (
                "No 'token_env' is configured for this source; add one and export a "
                "GitHub token with repo read access."
            )
        if self._token() is None:
            return f"${self.token_env} is not set in the environment."
        verb = "is set but was rejected" if invalid else "is set"
        return f"${self.token_env} {verb}; confirm the token has read access."

    def _write_cache(self, *, sha: str, files: dict[str, bytes]) -> None:
        """Materialise the subtree beside the old one, then flip the index."""
        self._refuse_a_foreign_index()
        self.cache_dir.mkdir(parents=True, exist_ok=True)
        staging = self.cache_dir / f".{sha}.partial"
        shutil.rmtree(staging, ignore_errors=True)
        try:
            for rel, blob in files.items():
                dest = staging / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(blob)

            final = self.cache_dir / sha
            shutil.rmtree(final, ignore_errors=True)
            staging.rename(final)
        finally:
            shutil.rmtree(staging, ignore_errors=True)

        self.index_path.write_text(
            json.dumps(
                {
                    "source": self.name,
                    "repo": self.repo,
                    "ref": self.ref,
                    "path": self.path,
                    "sha": sha,
                    "fetched_at": datetime.now(timezone.utc).isoformat(),
                    "file_count": len(files),
                },
                indent=2,
                sort_keys=True,
            )
            + "\n",
            encoding="utf-8",
        )
        self._prune(keep=sha)

    def _refuse_a_foreign_index(self) -> None:
        """Raise if a file of somebody else is where the index goes: the cache root
        can be any folder, and one in it can have the name of a source (#1199)."""
        if not self.index_path.exists() or "sha" in (self.read_index() or {}):
            return
        # The index of a cache can have been cut short.
        if self._trees() or not self.index_path.stat().st_size:
            return
        raise LibraryFetchError(
            f"Library source '{self.name}': {self.index_path} is there and isn't the index of a "
            "library cache. Set CIRCUITRY_CACHE_DIR, or the source's 'cache_dir', to a folder of its own."
        )

    def _trees(self) -> list[Path]:
        return [
            child
            for child in self.cache_dir.iterdir()
            if _TREE_NAME.fullmatch(child.name) and child.is_dir() and not child.is_symlink()
        ]

    def _prune(self, *, keep: str) -> None:
        """Drop superseded SHA directories so the cache stays bounded."""
        for tree in self._trees():
            if tree.name != keep:
                shutil.rmtree(tree, ignore_errors=True)


# ── helpers ──────────────────────────────────────────────────────────────────


def _is_wanted(filename: str) -> bool:
    return filename.endswith(FOLDER_SUFFIXES) or filename == MANIFEST_NAME


def _relative_to(root: str, item_path: str) -> str:
    """Path relative to the source's `path`, validated against traversal."""
    rel = item_path[len(root) :] if root and item_path.startswith(root) else item_path
    return _safe_relative_name(rel, original=item_path)


def _safe_relative_name(rel: str, *, original: str | None = None) -> str:
    """Normalise a cache-relative path, refusing anything that could escape:
    a file in a repository can be called ``..\\x.yml`` or ``C:x.yml``, and
    Windows takes those for more than a name."""
    parts = [p for p in rel.lstrip("/").split("/") if p not in ("", ".")]
    escapes = os.name == "nt" and any("\\" in p or ":" in p for p in parts)
    if not parts or escapes or any(p == ".." for p in parts):
        raise LibraryFetchError(
            f"Refusing to cache unsafe repository path: {(original or rel)!r}"
        )
    return "/".join(parts)


def _safe_dir_name(name: str) -> str:
    """A source name is user-supplied; keep it from escaping the cache root."""
    cleaned = "".join(c if (c.isalnum() or c in "-_.") else "_" for c in name)
    return cleaned.strip(".") or "source"


def _quote(value: str) -> str:
    return urllib.parse.quote(value, safe="")


def _quote_path(value: str) -> str:
    return urllib.parse.quote(value, safe="/")


def _format_reset(raw: str | None) -> str:
    if not raw:
        return ""
    try:
        stamp = datetime.fromtimestamp(int(raw), tz=timezone.utc)
    except (ValueError, OSError, OverflowError):
        return ""
    return stamp.strftime("%Y-%m-%d %H:%M:%SZ")
