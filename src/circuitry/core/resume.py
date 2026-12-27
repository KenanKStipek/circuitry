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

An unnamed ``if`` or loop has no node. What it decided and whether it
finished is recorded in the enclosing group's ``meta.unnamed`` (#1116, see
``start_unnamed_record``), and that record answers the same questions a node
would. An unnamed loop that didn't finish still runs from its first pass: all
its passes write the same nodes, so what an unfinished one left can't be told
from what the pass before it left.
"""

from __future__ import annotations

import hashlib
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal

if TYPE_CHECKING:
    from .store import Store

__all__ = [
    "RESUME_MODES",
    "Cursor",
    "RegionResume",
    "Resume",
    "ResumeMode",
    "effect_completed_ok",
    "forget_effects",
    "forget_unnamed_record",
    "forget_unnamed_records",
    "is_from_earlier_step",
    "nested_record_key",
    "own_node",
    "saved_unnamed_record",
    "start_unnamed_record",
]

#: A ``dynamic``'s or ``use``'s ``resume:`` (#590): what ``--resume`` does
#: with the scope when its saved node did not finish without error.
#: ``continue`` (the default) reuses its finished effects, as described
#: above; ``restart`` runs it from its first effect in a fresh state.
ResumeMode = Literal["continue", "restart"]
RESUME_MODES: tuple[ResumeMode, ...] = ("continue", "restart")

#: In a node's ``meta``: see ``is_from_earlier_step``.
FROM_EARLIER_STEP = "from_earlier_step"


@dataclass(frozen=True)
class Cursor:
    """Where a run begins that starts from a step of an earlier one (#1106):
    one level for each container on the way, outermost first, as
    ``core.rewind.rewind`` made them. An empty one means that there is nothing
    to go into: the effect it was handed to runs from its start."""

    levels: Sequence[Mapping[str, Any]]

    def __bool__(self) -> bool:
        return bool(self.levels)

    @property
    def level(self) -> Mapping[str, Any]:
        return self.levels[0]

    @property
    def rest(self) -> Cursor:
        return Cursor(self.levels[1:])


#: What a container is told about the state it finds: False, it runs from its
#: start; True, ``--resume``, each node says whether it finished; a cursor,
#: ``--from``, the place says what is reused.
Resume = bool | Cursor


class RegionResume:
    """Which effects of one list are reused: the ``effects`` of a chain, a
    branch or the body of a pass. The one place that says it for all three."""

    def __init__(self, resume: Resume) -> None:
        self._cursor = resume if isinstance(resume, Cursor) and resume else None
        self._active = resume is True

    @property
    def set_at(self) -> int | None:
        """The effect whose value was set, which counts as finished."""
        if self._cursor is None or not self._cursor.level.get("done"):
            return None
        return int(self._cursor.level["at"])

    @property
    def asks_nodes(self) -> bool:
        """Whether each node is still asked if it finished."""
        return self._active

    def reuses(self, index: int, node: Any) -> bool:
        if self._cursor is None:
            return self._active and effect_completed_ok(node)
        at = self._cursor.level["at"]
        return bool(index < at or index == self.set_at)

    def goes_into(self, index: int, node: Any) -> Resume:
        """What effect *index*, which isn't reused, is told. *node* is what is
        saved of it, or None."""
        if self._cursor is None:
            return self._active and node is not None
        return self._cursor.rest or False if index == self._cursor.level["at"] else False

    def ran(self) -> None:
        """An effect ran, so what is saved of the later ones is stale."""
        self._active = False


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


def is_from_earlier_step(node: Any) -> bool:
    """True when *node* is what a step in an unnamed ``if`` or loop left, and the
    later effect with the same name hasn't begun (see ``forget_effects``)."""
    meta = node.get("meta") if isinstance(node, dict) else None
    return isinstance(meta, dict) and meta.get(FROM_EARLIER_STEP) is True


def own_node(nodes: Mapping[str, Any], name: Any) -> None:
    """The effect *name* begins, or a run goes back into the ``if`` or loop that
    its node is from: the node is that of the step again."""
    node = nodes.get(name)
    if isinstance(node, dict) and is_from_earlier_step(node):
        del node["meta"][FROM_EARLIER_STEP]


def nested_record_key(parent: str | None, region: str, index: int) -> str | None:
    """The key of an unnamed ``if``'s or loop's own unnamed child.

    *parent* is the unnamed container's own key, *region* the branch
    (``then``/``else``) or ``body``, so ``1.then.0`` is the first effect of the
    ``then`` branch of the second effect. A container that keeps no record
    (``None``) has no children that keep one.
    """
    return None if parent is None else f"{parent}.{region}.{index}"


def saved_unnamed_record(
    node: Any, key: str | None, *, kind: str, steps: Iterable[str]
) -> dict[str, Any] | None:
    """What *node* recorded about the unnamed ``if`` or loop at *key* (#1116).

    None when the record is of something else: after ``--force`` with an
    edited document, another ``if`` or loop can stand at the same place. Its
    *kind* (``if``/``loop``) and the names of its *steps* both have to fit.
    """
    if key is None or not isinstance(node, dict):
        return None
    meta = node.get("meta")
    records = meta.get("unnamed") if isinstance(meta, dict) else None
    record = records.get(key) if isinstance(records, dict) else None
    if not isinstance(record, dict):
        return None
    if record.get("type") != kind or record.get("steps") != sorted(steps):
        return None
    return record


def start_unnamed_record(
    node: dict[str, Any],
    key: str,
    *,
    kind: str,
    steps: Iterable[str],
    outcome: dict[str, Any],
) -> dict[str, Any]:
    """Put a fresh record at ``meta.unnamed.<key>`` of the enclosing *node*.

    An unnamed ``if`` or loop has no node of its own; this is the one place
    that says what it decided (*outcome*) and whether it finished (#1116).
    ``completed_at`` and ``error`` mean what they mean in a node's ``meta``.
    A pass of a named loop has no ``meta``, so its records are in the loop's,
    under ``iter_<N>.<index>``.
    """
    meta = node.get("meta")
    if not isinstance(meta, dict):
        meta = {}
        node["meta"] = meta
    records = meta.get("unnamed")
    if not isinstance(records, dict):
        records = {}
        meta["unnamed"] = records
    fresh = {
        "type": kind,
        "steps": sorted(steps),
        **outcome,
        "completed_at": None,
        "error": None,
    }
    records[key] = fresh
    return fresh


def forget_unnamed_records(node: Any, *, under: str | None = None) -> None:
    """Drop what an earlier run recorded, before *node*'s effects run anew:
    all of it, or only the keys that begin with *under* and a dot."""
    meta = node.get("meta") if isinstance(node, dict) else None
    if not isinstance(meta, dict):
        return
    records = meta.get("unnamed")
    if not isinstance(records, dict):
        return
    for key in [k for k in records if under is None or k.startswith(f"{under}.")]:
        del records[key]
    if not records:
        del meta["unnamed"]


def forget_unnamed_record(node: Any, key: str) -> None:
    """Drop the record at *key* in *node*, and those of what is in it."""
    meta = node.get("meta") if isinstance(node, dict) else None
    records = meta.get("unnamed") if isinstance(meta, dict) else None
    if not isinstance(meta, dict) or not isinstance(records, dict):
        return
    for k in [k for k in records if k == key or k.startswith(f"{key}.")]:
        del records[k]
    if not records:
        del meta["unnamed"]


def forget_effects(
    effects: Sequence[Any],
    first: int,
    ended_inside: bool = False,
    *,
    store: Store,
    prefix: str = "",
) -> None:
    """Drop what an earlier run saved of *effects* from the one at *first* on.

    ``--until`` ended the run before it. The next ``--resume`` asks each node
    whether it finished, and these came from steps that ran again since. *store*
    is that of a group, a named ``if`` or a pass of a named loop; its unnamed
    effects are recorded under *prefix*.

    A name that a step in an unnamed ``if`` or loop before *first* writes, too,
    stays, because its value can still be read. If an effect from *first* on has
    that name itself, the node says that it isn't from that one
    (``is_from_earlier_step``). The ``if`` or loop is still reused, by its record,
    and the effect runs from its start. *ended_inside* says that the run ended in
    the effect before *first*. That one has to go on in its own steps, so their
    nodes stay as they are, and nothing after it is asked.
    """
    from .dynamic import region_effect_names

    before = region_effect_names(effects[:first])
    with store._lock:
        for name in region_effect_names(effects[first:]) - before:
            store.state.pop(name, None)
        for effect in () if ended_inside else effects[first:]:
            own = getattr(effect, "name", None)
            node = store.state.get(own) if own in before else None
            meta = node.get("meta") if isinstance(node, dict) else None
            if isinstance(meta, dict):
                meta[FROM_EARLIER_STEP] = True
        for index in range(first, len(effects)):
            forget_unnamed_record(store.record_node, f"{prefix}{index}")
