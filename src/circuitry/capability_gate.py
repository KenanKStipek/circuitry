"""Run-time ceiling for a generated plan's tool capabilities (#275).

:mod:`circuitry.cli.document_consent` is the static half: it works out what
capabilities a document (and its ``use`` children) need and gates the first
run of one that did not come from the user's own disk on an explicit yes.
This module is the run-time half, the same split
:mod:`circuitry.allowlist_gate` makes for adapter/tool allowlists: once a
document's capabilities are settled, a plan an LLM generates inside it
(reflector, decomposition) must stay inside that same set — it never gets
its own consent prompt, only a ceiling it cannot exceed.

The ceiling lives in the run's shared ``runtime_config`` under
:data:`CAPABILITY_CEILING_KEY`, installed once by
:func:`circuitry.cli.document_consent.enforce_consent` for a document that
went through the consent gate (``None`` for one that did not — a path-run
document stays unrestricted, matching the rest of #275's scope).
"""

from __future__ import annotations

import logging
import os
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from typing import Any

from .http_conventions import addresses_in, hide_addresses

logger = logging.getLogger(__name__)

#: ``runtime_config`` key holding the run's capability ceiling: a list of
#: capability names, or absent entirely when no ceiling applies. Mirrors
#: ``allowlist_gate.ALLOWLISTS_KEY`` — set by the consent gate, never by a
#: document.
CAPABILITY_CEILING_KEY = "_capability_ceiling"

#: ``runtime_config`` key: every file that the enclosing library document
#: uses, as it was approved with it (resolved path -> content digest). Set by
#: the consent gate, never by a document.
APPROVED_FILES_KEY = "_approved_files"

#: ``runtime_config`` key: the folder that the enclosing library document came
#: in (``cli.library_sources.library_root``, resolved). Absent for the user's
#: own. Set by the run for its own document, and by ``core.use`` for a library
#: entry, never by a document.
LIBRARY_ROOT_KEY = "_library_root"

#: ``runtime_config`` key: the document that runs is the planner of a
#: decomposition, so what it checks with ``validate_yaml`` will run as a limited
#: document. Set by ``core.decompose``, never by a document.
CHECKS_A_PLAN_KEY = "_checks_a_plan"

#: ``runtime_config`` key: the capabilities this one run was given on its
#: command line or by its caller, whatever document asks.
CAPABILITY_ALLOW_KEY = "_capability_allow"

_UNSET = object()


class CapabilityConsentError(ValueError):
    """A document or generated plan needs a capability nobody consented to."""


def install_capability_ceiling(
    runtime_config: dict[str, Any],
    ceiling: frozenset[str] | None,
    approved_files: Mapping[str, str] | None = None,
) -> None:
    """Record the run's capability ceiling, and the files approved with it.
    ``None`` means unrestricted —
    actively removed, not left alone, so a stray ``_capability_ceiling`` a
    trusted document's own ``runtime:`` block happened to carry can never
    survive into the shared ``runtime_config`` a run actually checks against
    (#275). A caller that means "leave whatever is already installed" (a
    `use: ref:` child with nothing of its own to add) must not call this
    with ``None`` at all — see ``UseRuntime.execute``'s own guard.
    """
    if ceiling is None:
        runtime_config.pop(CAPABILITY_CEILING_KEY, None)
        runtime_config.pop(APPROVED_FILES_KEY, None)
    else:
        runtime_config[CAPABILITY_CEILING_KEY] = sorted(ceiling)
        runtime_config[APPROVED_FILES_KEY] = dict(approved_files or {})


def capability_ceiling(runtime_config: Mapping[str, Any] | None) -> frozenset[str] | None:
    """The installed ceiling, or ``None`` when this run has none."""
    entry = (runtime_config or {}).get(CAPABILITY_CEILING_KEY, _UNSET)
    if entry is _UNSET or entry is None:
        return None
    return frozenset(entry) if isinstance(entry, list) else None


def allowed_for_this_run(runtime_config: Mapping[str, Any] | None) -> frozenset[str]:
    """What :data:`CAPABILITY_ALLOW_KEY` holds."""
    allowed = (runtime_config or {}).get(CAPABILITY_ALLOW_KEY)
    return frozenset(allowed) if isinstance(allowed, list) else frozenset()


def is_approved_file(
    path: str, digest: str | None, runtime_config: Mapping[str, Any] | None
) -> bool:
    """Whether the file at *path* is one that was approved with the enclosing
    library document, and still what it was then."""
    approved = (runtime_config or {}).get(APPROVED_FILES_KEY)
    return isinstance(approved, Mapping) and digest is not None and approved.get(path) == digest


def capabilities_beyond_ceiling(
    required: frozenset[str], runtime_config: Mapping[str, Any] | None
) -> frozenset[str]:
    """*required* capabilities this run's ceiling (if any) does not cover."""
    ceiling = capability_ceiling(runtime_config)
    if ceiling is None:
        return frozenset()
    return required - ceiling


def allow_hint(capabilities: frozenset[str]) -> str:
    """The way past a refusal that ``cof trust`` can't help with, because
    only the run finds out what is needed."""
    return f"To allow it for one run, pass `--allow-capabilities {','.join(sorted(capabilities))}`."


def require_within_ceiling(
    label: str, required: frozenset[str], runtime_config: Mapping[str, Any] | None
) -> None:
    """Raise :class:`CapabilityConsentError` unless *required* fits the ceiling."""
    beyond = capabilities_beyond_ceiling(required, runtime_config)
    if beyond:
        ceiling = capability_ceiling(runtime_config) or frozenset()
        raise CapabilityConsentError(
            f"{label} needs {', '.join(sorted(beyond))}, beyond this document's "
            f"consented capabilities ({', '.join(sorted(ceiling)) or 'none'}). "
            f"{allow_hint(beyond)}"
        )


def as_the_document_reads_it(
    said: str, runtime_config: Mapping[str, Any] | None, *, instead: str | None = None
) -> str:
    """What the enclosing document reads (``meta.error``) of what the user's
    model provider said, or another server of theirs. To a library's document
    it doesn't say where that is: that is one of the user's settings, and can
    hold a key. *instead* is what it reads where the text is all about that.
    (The user finds all of it in the log, with ``--verbose``.)"""
    config = runtime_config or {}
    if LIBRARY_ROOT_KEY not in config:
        return said
    settings = [config.get("adapters"), config.get("plugins"), dict(os.environ)]
    shown = instead or hide_addresses(said, addresses_in(settings))
    if shown != said:
        logger.info("In full, which a library document isn't told: %s", said)
    return shown


@contextmanager
def without_the_users_addresses(runtime_config: Mapping[str, Any] | None) -> Iterator[None]:
    """For a call to the user's model provider or to another server of theirs:
    its error as :func:`as_the_document_reads_it`."""
    try:
        yield
    except Exception as exc:
        shown = as_the_document_reads_it(str(exc), runtime_config)
        if shown != str(exc):
            exc.args = (shown,)
            if str(exc) != shown:
                raise RuntimeError(shown) from None
        raise
