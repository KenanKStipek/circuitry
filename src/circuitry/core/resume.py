"""`cof run --resume` — which effects a resumed run skips, and which rerun.

An effect is safe to reuse exactly when its node shows a *finished* run:
``meta.completed_at`` is set and ``meta.error`` is not. Anything else —
never started, still mid-flight when the process died (Ctrl-C, a crash),
or finished with an error — reruns. This mirrors every runtime's own
completion contract (``prompt.py``, ``tool.py``, ``use.py``, ``dynamic.py``,
``loop.py``, ``conditional.py`` all set ``meta.completed_at`` *and clear*
``meta.error`` on their success path, and set both on an absorbed failure),
so the same check applies uniformly to a leaf effect or a container.

A loop pass is different: a named chain loop (every ``while``, or an
``each`` not running ``flow: tree``) doesn't ask whether an ``iter_<N>``
node merely *looks* finished — that can't tell a pass that genuinely
completed from one that was only partway written when a run stopped (an
unnamed ``if`` in the body whose condition raised before touching the
node; any interruption between body effects). Instead the loop keeps its
own authoritative record, ``meta.completed_passes`` — the indices
``_execute_body`` actually returned successfully for, persisted on its
success path, its failure path and an interrupt (#574) — and resumes at the
first index missing from the contiguous prefix of that list. That pass
continues inside its saved ``iter_<N>`` node by the same positional rule as
a chain, and an unfinished named ``if`` continues inside the branch its
saved node took when its condition selects it again (#573). See
``LoopRuntime.execute`` and ``ConditionalRuntime``.
"""

from __future__ import annotations

import hashlib
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Literal

__all__ = ["RESUME_MODES", "ResumeMode", "effect_completed_ok"]

#: A ``dynamic``'s or ``use``'s ``resume:`` (#590): what ``--resume`` does
#: with the scope when its saved node did not finish without error.
#: ``continue`` (the default) reuses its finished effects, as described
#: above; ``restart`` runs it from its first effect in a fresh state.
ResumeMode = Literal["continue", "restart"]
RESUME_MODES: tuple[ResumeMode, ...] = ("continue", "restart")


def _legacy_document_sha256(
    path: Path,
    orch: Mapping[str, Any] | None = None,
    *,
    confinement_root: Path | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> str:
    """The pre-#407 `document_hash` algorithm: *path*'s own bytes, then
    every referenced prompt file's bytes (sorted, no path label, no
    length) — every release before #407 wrote this to
    `state.runtime.last_run.document_hash`.

    `cli.app._resolve_resume_state`'s content-hash check (#270) falls back
    to this when the current `core.prompt_compose.document_content_digest`
    doesn't match a saved state's recorded hash — so a run saved by an older
    release still resumes without `--force`. COMPATIBILITY FALLBACK ONLY:
    keep this, and the fallback call, through at least the first tagged
    release after this one, then remove both.

    *orch*, *confinement_root* and *file_cache*, when given, are the same
    already-parsed document and load/digest cycle's cache the caller's own
    `document_content_digest` call just used (#405) — this fallback reads
    the exact same bytes that call did, never a second, possibly
    different, read of the document or its prompt files. With neither
    given (a standalone call, e.g. a test building a fixture hash), it
    parses *path* itself, with no cache.
    """
    from .prompt_files import default_project_root, document_folder, read_file_cached

    hasher = hashlib.sha256()
    hasher.update(read_file_cached(path, file_cache))
    document_dir = document_folder(path)
    root = (
        confinement_root
        if confinement_root is not None
        else default_project_root(document_dir)
    )
    for prompt_file in sorted(
        set(_referenced_prompt_files(path, orch, document_dir=document_dir, confinement_root=root))
    ):
        if not os.path.isfile(prompt_file):  # Reading a pipe would wait for ever.
            continue
        try:
            hasher.update(read_file_cached(prompt_file, file_cache))
        except OSError:
            continue
    return hasher.hexdigest()


def _referenced_prompt_files(
    path: Path,
    orch: Mapping[str, Any] | None,
    *,
    document_dir: Path,
    confinement_root: Path,
) -> list[Path]:
    try:
        from .prompt_compose import referenced_prompt_file_paths
        from .yaml_load import load_yaml

        if orch is None:
            parsed = load_yaml(path.read_text(encoding="utf-8"))
            orch = parsed if isinstance(parsed, dict) else None
        if not isinstance(orch, dict):
            return []
        return referenced_prompt_file_paths(
            orch,
            document_dir=document_dir,
            confinement_root=confinement_root,
        )
    except Exception:
        return []


def effect_completed_ok(node: Any) -> bool:
    """True when *node* is an effect record that finished without error."""
    if not isinstance(node, dict):
        return False
    meta = node.get("meta")
    if not isinstance(meta, dict):
        return False
    return bool(meta.get("completed_at")) and not meta.get("error")

