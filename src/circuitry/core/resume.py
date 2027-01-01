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
``LoopRuntime.execute`` and ``ConditionalRuntime``. A named loop with
``flow: tree`` can have several unfinished passes: see ``core.tree_passes``.

An unnamed ``if`` or loop has no node. What it decided and whether it
finished is recorded in the enclosing group's ``meta.unnamed`` (#1116, see
``start_unnamed_record``), and that record answers the same questions a node
would. An unnamed loop that didn't finish still runs from its first pass: all
its passes write the same nodes, so what an unfinished one left can't be told
from what the pass before it left.

What begins again finds what was there before it began the first time, and nothing that it
had left itself (#1273, #1276). ``meta.writes`` has what was there. A group that can write no
node again has no ``writes``: there, ``meta.created_at`` says whether the run itself wrote a
node (``first_started_at``), and what was in its place before that is gone.

A run that goes on after a restart (``AFTER_RESTART_KEY``) isn't another try: nobody has
asked for one. There, what had ended with an error counts as finished, too. If nothing had
taken that error, it is raised again where the step stands (``failure_to_hand_on``).
"""

from __future__ import annotations

import copy
import hashlib
import logging
import os
import re
from collections.abc import Callable, Collection, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal

if TYPE_CHECKING:
    from .dynamic import DynamicDefinition
    from .loop import LoopDefinition
    from .store import Store
    from .use import UseDefinition

logger = logging.getLogger(__name__)

__all__ = [
    "AFTER_RESTART_KEY",
    "BEGAN_AGAIN_KEY",
    "CUT_OFF",
    "FAILED_BRANCHES",
    "FIRST_N",
    "FIRST_STARTED_KEY",
    "RESUME_MODES",
    "WRITTEN_OVER",
    "Cursor",
    "EndedBefore",
    "RegionResume",
    "Resume",
    "ResumeMode",
    "began_again",
    "begin_step",
    "beginning_again",
    "can_go_on",
    "drop_bad_writes",
    "effect_completed_ok",
    "end_loop",
    "failure_to_hand_on",
    "first_started_at",
    "forget_effects",
    "forget_ends_below",
    "forget_names",
    "forget_pass",
    "forget_shared",
    "forget_unnamed_record",
    "forget_unnamed_records",
    "forget_what_runs_again",
    "forget_what_runs_again_in",
    "has_ended",
    "has_writes",
    "has_writes_for",
    "is_from_before",
    "is_over",
    "is_parallel",
    "is_question",
    "last_write",
    "nested_record_key",
    "next_number",
    "note_cut_off",
    "note_writer",
    "of_earlier_try",
    "own_node",
    "place_order",
    "restarting",
    "saved_unnamed_record",
    "sort_notes",
    "start_unnamed_record",
    "start_writes",
    "started_at",
    "take_back",
    "try_since",
    "writes_of",
    "written_again",
]

#: A ``dynamic``'s or ``use``'s ``resume:`` (#590): what ``--resume`` does
#: with the scope when its saved node did not finish without error.
#: ``continue`` (the default) reuses its finished effects, as described
#: above; ``restart`` runs it from its first effect in a fresh state.
ResumeMode = Literal["continue", "restart"]
RESUME_MODES: tuple[ResumeMode, ...] = ("continue", "restart")

#: In the runtime configuration of what is in a container that a resumed run always begins
#: again: why, for a person who has answered a question in there.
BEGAN_AGAIN_KEY = "_began_again"

#: In the runtime configuration of a run that goes on after a restart, where another one was
#: killed (``cof answer``). ``--resume`` of a run that has ended doesn't have it: somebody
#: tries that again. Only ``RegionResume`` and what is around it ask for this. Its value is
#: the time at which this try began: what had failed earlier has to be done again, and the
#: run hadn't got to it when it was killed (``try_since``).
AFTER_RESTART_KEY = "_after_restart"

#: In the runtime configuration of a run that goes on, after a restart too: when the first
#: run began. What has a ``meta.created_at`` from then on is the run's own.
FIRST_STARTED_KEY = "_first_started_at"

#: In the record of a loop without a name whose passes run in turn, until it has ended
#: without an error: the number of the first step of its first pass (``n`` is that of the
#: last one). The loop begins again as a whole, so this counts as a beginning in
#: ``note_writer``.
FIRST_N = "first_n"
#: Marks a version in ``before`` that is only kept for such a loop.
_FOR_LOOP = "for_loop"

#: In the ``meta`` of a ``flow: tree`` group that isn't over: which of its branches have
#: failed, in this order, and with what type of exception. The group's own text has both, and
#: the nodes of the branches have neither. A run that goes on after a restart needs it.
FAILED_BRANCHES = "failed_branches"

#: A pass in a loop's node.
_PASS = re.compile(r"iter_[0-9]+\Z")
#: Where an effect stands in its group (``nested_record_key``).
_PLACE = re.compile(
    r"finally|((iter_[0-9]{1,9}|then|else)\.)?[0-9]{1,9}(\.(then|else|body)\.[0-9]{1,9})*"
)
_MAX_N = 2**53

#: In the ``meta`` of a container, or the record of one without a name, whose ``error`` isn't
#: a failure: a signal or a limit had stopped the run in there. It has a ``completed_at``,
#: too, but steps of it still have to be done.
CUT_OFF = "cut_off"

#: What a node's ``meta`` says of a step that didn't run: a profile had disabled it, or
#: ``--set`` gave it its value. Or that electricity couldn't run it, or that it was cut off.
_MARKS = ("disabled", "edited", "refused", CUT_OFF)

#: The node of a step that had ended when a later one of the same name began, and that
#: no step has seen since (``own_node``).
WRITTEN_OVER: dict[str, Any] = {"value": None, "meta": {"completed_at": True}}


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


class EndedBefore(RuntimeError):
    """The failure of a step that had ended before the restart."""

    #: What the text of a ``flow: tree`` group calls it, if several of its branches fail.
    shown_type = RuntimeError.__name__


class RegionResume:
    """Which effects of one list are reused: the ``effects`` of a chain, a
    branch or the body of a pass. The one place that says it for all three."""

    def __init__(self, resume: Resume, runtime_config: Mapping[str, Any]) -> None:
        self._cursor = resume if isinstance(resume, Cursor) and resume else None
        self._active = resume is True
        self._try_since = try_since(runtime_config) if self._active else None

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

    @property
    def asks_inputs(self) -> bool:
        """Whether a finished ``use`` runs again if it gets other inputs now."""
        return self._active and self._try_since is None

    def raise_if_failed(self, effect: Any, node: Any, *, by_name: bool = False) -> None:
        """If *effect* had failed before the restart, and its ``on_error`` hadn't taken that,
        fail as it did, without running it. *by_name*: its name is in front of the text, as
        a branch and a pass have it."""
        since = self._try_since
        failure = None if since is None else failure_to_hand_on(effect, node, since)
        if failure is None:
            return
        name = getattr(effect, "name", None)
        if by_name and name:
            raise RuntimeError(f"{name}: {failure}") from failure
        raise failure

    def reuses(self, index: int, node: Any) -> bool:
        """Whether effect *index* is reused. With None for its *node*: whether it is
        whatever is saved of it, so that not even ``enabled: false`` takes it away."""
        if self._cursor is None:
            return self._active and is_over(node, self._try_since)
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


def try_since(runtime_config: Mapping[str, Any]) -> str | None:
    """Since when a run that goes on after a restart is at it. None for any other run."""
    since: str | None = runtime_config.get(AFTER_RESTART_KEY)
    return since


def first_started_at(runtime_config: Mapping[str, Any]) -> str | None:
    """When the first run began of those that this one goes on with. None if that isn't
    known, or if this one goes on with none."""
    first: str | None = runtime_config.get(FIRST_STARTED_KEY)
    return first


def of_earlier_try(meta: Mapping[str, Any], since: str) -> bool:
    """Whether a step with this *meta* had failed before the try that began at *since*."""
    # Both engines write these in UTC, so that their order is the one of the texts.
    return bool(meta.get("error")) and str(meta.get("completed_at") or since) < since


def is_from_before(node: Any, since: str) -> bool:
    """Whether what *node* says of its step is from before the try that began at *since*,
    whether it had worked or not."""
    meta = node.get("meta") if isinstance(node, dict) else None
    if not isinstance(meta, dict):
        return False
    return str(meta.get("completed_at") or meta.get("created_at") or since) < since


def is_over(node: Any, since: str | None) -> bool:
    """Whether a resumed run leaves *node* as it is. *since* is ``try_since``."""
    return effect_completed_ok(node) or (since is not None and has_ended(node, since))


def has_ended(node: Any, since: str) -> bool:
    """True when *node* is an effect record that finished, with an error in the try that
    began at *since*, or without."""
    meta = node.get("meta") if isinstance(node, dict) else None
    if not isinstance(meta, dict) or not meta.get("completed_at"):
        return False
    # In the pause before its next try, a tool has the end of the one before.
    if of_earlier_try(meta, since):
        return False
    if "attempts" in meta and "retries_used" not in meta:
        return False
    # What electricity can't run stopped its run, whatever `on_error` said.
    return "refused" not in meta and CUT_OFF not in meta


def note_cut_off(meta: dict[str, Any], exc: BaseException) -> None:
    """A container ends with *exc*, which its *meta* gets as its ``error``. Call this before
    ``completed_at`` is there: another thread can hand the state over at any time."""
    if not isinstance(exc, Exception):
        meta[CUT_OFF] = True


def failure_to_hand_on(effect: Any, node: Any, since: str) -> EndedBefore | None:
    """What *effect* raised when it ended, as its *node* has it. None if it hasn't ended, had
    no error, or its ``on_error`` had passed over that."""
    from .conditional import ConditionalDefinition
    from .report import ReportDefinition
    from .use import UseDefinition

    if not has_ended(node, since) or node["meta"].get("error") is None:
        return None
    meta = node["meta"]
    is_handed_on = getattr(effect, "on_error", "fail") == "fail"
    if isinstance(effect, ConditionalDefinition):
        is_handed_on = is_handed_on or meta.get("branch_failed") is True
    if isinstance(effect, ReportDefinition) or not is_handed_on:
        return None
    text = str(meta["error"])
    if isinstance(effect, UseDefinition):
        given = meta.get("resolved_path") or effect.ref or effect.path or effect.orchestration
        text = f"use '{effect.name}' -> {given or 'inline'}: {text}"
    return EndedBefore(text)


def written_again(effects: Sequence[Any], cleanup: Sequence[Any] = ()) -> set[str]:
    """The names in this group whose node can be written more than once: several steps
    have the name, or it is in a loop without a name, which writes the same nodes in
    each pass. (*cleanup*: the group's ``finally:``.)"""
    from .conditional import ConditionalDefinition
    from .dynamic import region_effect_names
    from .loop import LoopDefinition

    seen: set[str] = set()
    again: set[str] = set()
    for effect in (*effects, *cleanup):
        names = region_effect_names([effect])
        again |= names & seen
        seen |= names
        if getattr(effect, "name", None):
            continue
        if isinstance(effect, LoopDefinition):
            again |= names
        elif isinstance(effect, ConditionalDefinition):
            again |= written_again(effect.then_effects) | written_again(effect.else_effects)
    return again


def start_writes(
    node: dict[str, Any],
    effects: Sequence[Any],
    cleanup: Sequence[Any] = (),
    *,
    prefix: str = "",
    goes_on: bool,
) -> frozenset[str]:
    """A group begins, or *goes_on* where an earlier run left it: the names that
    ``meta.writes`` of its *node* tells about (``Store.noted``), none if it can write
    no node again. An older version left no ``writes``. Then the group goes on without
    them, because the half of them would be wrong."""
    from .dynamic import region_effect_names

    begun = goes_on and any(key not in ("value", "meta") for key in node)
    if begun and not has_writes_for(node, effects, cleanup, prefix=prefix):
        return frozenset()
    if not begun:
        if not written_again(effects, cleanup):
            node["meta"].pop("writes", None)
            return frozenset()
        node["meta"]["writes"] = {}
    return frozenset(region_effect_names([*effects, *cleanup]))


def has_writes_for(
    node: dict[str, Any],
    effects: Sequence[Any],
    cleanup: Sequence[Any] = (),
    *,
    prefix: str = "",
) -> bool:
    """Whether ``meta.writes`` of *node* is about these *effects*. If not, it goes: the
    document has changed since, and what it says would be about other steps."""
    if not has_writes(node):
        return False
    from .dynamic import region_effect_names

    places = {(name, place) for place, name in _places(effects, prefix)}
    places |= {(name, "finally") for name in region_effect_names(cleanup)}

    def fits(key: str, by: str) -> bool:
        head = _of_pass(key)
        return by.startswith(head) and (key[len(head) :], by[len(head) :]) in places

    if not written_again(effects, cleanup) or not all(
        fits(key, version["by"])
        for key, entry in node["meta"]["writes"].items()
        for version in (entry, *entry.get("before", ()))
        if version["by"] is not None
    ):
        del node["meta"]["writes"]
        return False
    return True


def _places(effects: Sequence[Any], prefix: str) -> Iterator[tuple[str, str]]:
    """Each place where a named step of *effects* can stand in ``by``, with its name."""
    from .conditional import ConditionalDefinition
    from .dynamic import region_effect_names
    from .loop import LoopDefinition

    for index, effect in enumerate(effects):
        place = f"{prefix}{index}"
        if getattr(effect, "name", None):
            yield place, effect.name
        elif isinstance(effect, ConditionalDefinition):
            yield from _places(effect.then_effects, f"{place}.then.")
            yield from _places(effect.else_effects, f"{place}.else.")
        elif isinstance(effect, LoopDefinition) and is_parallel(effect):
            yield from ((place, name) for name in region_effect_names(effect.body))
        elif isinstance(effect, LoopDefinition):
            yield from _places(effect.body, f"{place}.body.")


def is_parallel(loop: LoopDefinition) -> bool:
    """Whether the passes of *loop* run at the same time. Without a name, they also
    write the same nodes."""
    return loop.flow == "tree" and loop.each_def is not None


def has_writes(node: Any) -> bool:
    """Whether ``meta.writes`` of *node* says who wrote each node of the group."""
    meta = node.get("meta") if isinstance(node, Mapping) else None
    return isinstance(meta, dict) and isinstance(meta.get("writes"), dict)


def _of_pass(place: str) -> str:
    """What the names of the list that *place* is in begin with in ``meta.writes``. A
    loop has those of each pass, since a pass has no ``meta``."""
    first, dot, _ = place.partition(".")
    return f"{first}." if dot and _PASS.match(first) else ""


def writes_of(node: Any, place: str) -> dict[str, dict[str, Any]]:
    """By name, what *node* says of who wrote the nodes of the list that *place* is in."""
    if not has_writes(node):
        return {}
    head = _of_pass(place)
    return {
        key[len(head) :]: entry
        for key, entry in node["meta"]["writes"].items()
        if key.startswith(head)
    }


def last_write(node: Any, place: str, name: str) -> dict[str, Any] | None:
    """Who wrote *name* last in the list that *place* is in."""
    if not has_writes(node):
        return None
    entry: dict[str, Any] | None = node["meta"]["writes"].get(_of_pass(place) + name)
    return entry


def own_node(
    node: Any, nodes: Mapping[str, Any], place: str | None, name: str, *, in_branch: bool = False
) -> Any:
    """What the effect *name* at *place* left, as far as *node*, the one with the
    ``meta``, says whose it is. None if the run hasn't got to that effect. *in_branch* of a
    tree, that the ``finally:`` wrote over it says nothing: it runs, too, if a branch never
    began."""
    if place is None or not has_writes(node):
        return nodes.get(name)
    entry = last_write(node, place, name)
    if entry is None:
        return None  # What is there is from before the group began.
    if entry["by"] == place:
        return nodes.get(name)
    if place_order(entry["by"]) < place_order(place):
        return None
    before = entry.get("before", ())
    unknown = None if in_branch and entry["by"] == "finally" else WRITTEN_OVER
    return next((v["node"] for v in before if v["by"] == place and "node" in v), unknown)


def started_at(node: Any, entry: Mapping[str, Any]) -> int:
    """The ``n`` that a run goes back to which starts from the step of *entry*. The
    passes of a ``flow: tree`` loop without a name start again together, so for a step in
    one it is where the loop began."""
    n: int = entry["n"]
    began = _loop_n(node, entry["by"])
    return began if 0 < began < n else n


def began_again(node: Any, entry: Mapping[str, Any]) -> bool:
    """Whether the ``flow: tree`` loop without a name that the step of *entry* is in has
    begun again since."""
    return _loop_n(node, entry["by"]) > int(entry["n"])


def _loop_n(node: Any, place: str) -> int:
    records = node["meta"].get("unnamed")
    record = records.get(place) if isinstance(records, dict) else None
    n = record.get("n") if isinstance(record, dict) else None
    return n if type(n) is int else 0


def next_number(store: Store, place: str) -> int:
    """That of the next step that begins in the list that *place* is in."""
    writes, head = store.record_node["meta"]["writes"], _of_pass(place)
    names = (head + name for name in store.noted)  # A loop has those of each pass there.
    return 1 + max((writes[name]["n"] for name in names if name in writes), default=0)


def beginning_again(runtime_config: Mapping[str, Any], why: str) -> dict[str, Any]:
    """*runtime_config* for what is in a container that a resumed run always begins again.
    The outermost one says *why*."""
    return {BEGAN_AGAIN_KEY: why, **runtime_config}


def restarting(runtime_config: dict[str, Any], effect: DynamicDefinition | UseDefinition) -> dict[str, Any]:
    """The same for what is in *effect*, if it has ``resume: restart``."""
    if effect.resume != "restart":
        return runtime_config
    return beginning_again(runtime_config, f"'{effect.name}' has 'resume: restart' and began again")


def begin_step(
    store: Store,
    effect: Any,
    place: str | None,
    resume: Resume,
    *,
    runtime_config: Mapping[str, Any],
) -> Resume:
    """*effect* at *place* begins, and isn't reused. Notes it, and says what it is told:
    *resume*, or False if the node that is there is from another step, or has only what
    an earlier run left (``forget_ends``, ``cli.paused_run.state_of``). A question takes an
    answer from before the restart only if this is True."""
    name = getattr(effect, "name", None)
    if resume is True and _begins_again(store, effect, place, runtime_config=runtime_config):
        resume = False
    if name and resume is True:
        saved = store.state.get(name)
        resume = not isinstance(saved, dict) or "meta" in saved
    place = place or store.noted_at
    if place is not None and name in store.noted:
        last = last_write(store.record_node, place, name)
        is_own = last is not None and last["by"] == place
        if not is_own:
            resume = False
        note_writer(store, name, place, goes_on=bool(resume) and can_go_on(effect))
        if not is_own:
            forget_ends_below(store, store.state.get(name))
    if name and is_question(effect):
        node = store.state.get(name)
        meta = node.get("meta") if isinstance(node, dict) else None
        asked = meta.get("question") if isinstance(meta, dict) else None
        store.ask_begins_at(
            name,
            goes_on=resume is True and isinstance(meta, dict),
            asked=asked.get("id") if isinstance(asked, dict) else None,
            began_again=runtime_config.get(BEGAN_AGAIN_KEY, "what is around it began again"),
        )
    if name:
        # After the node was noted: there, the marks belong to the step that was before.
        with store._lock:
            node = store.state.get(name)
            meta = node.get("meta") if isinstance(node, dict) else None
            if isinstance(meta, dict):
                for mark in _MARKS:
                    meta.pop(mark, None)
    return resume


def _begins_again(
    store: Store, effect: Any, place: str | None, *, runtime_config: Mapping[str, Any]
) -> bool:
    """Whether the unfinished *effect* begins again as a whole: one step, a loop without a name,
    or a reflector that has no plan to go on in. Then what it had left goes, and what was there
    before it is there again. (A question goes on, and a group with ``resume: restart`` drops its
    node itself.)"""
    from .loop import LoopDefinition
    from .reflector import ReflectorDefinition, goes_on_in_a_plan

    is_step = not isinstance(effect, _containers()) and not is_question(effect)
    if isinstance(effect, ReflectorDefinition) or (is_step and getattr(effect, "name", None)):
        node = store.state.get(effect.name)
        if not isinstance(node, dict):
            return False
        if isinstance(effect, ReflectorDefinition) and goes_on_in_a_plan(effect, node):
            return False
        since = first_started_at(runtime_config)
        if since is None and not has_writes(store.record_node):
            return False  # Nothing says what is the run's own.
        _put_back(store, place, effect.name, lambda entry: entry["by"] == place, since)
        return True
    if not isinstance(effect, LoopDefinition) or effect.name or place is None:
        return False
    node = store.record_node
    from .dynamic import region_effect_names

    names = region_effect_names(effect.body)
    # It had begun, also if its steps have changed since (`--force`).
    record = saved_unnamed_record(node, place, kind="loop", steps=None)
    if record is None:
        return True
    if not has_writes(node):
        for name in sorted(names):
            left = store.state.get(name)
            if isinstance(left, dict) and "meta" in left:
                _say_unknown(store, name)
    else:
        first = record.get("n" if is_parallel(effect) else FIRST_N)
        first = first if type(first) is int and first > 0 else None

        def is_later(entry: Mapping[str, Any]) -> bool:
            if first is not None:
                return bool(entry["n"] >= first)
            by = str(entry["by"])
            return by == place or by.startswith(f"{place}.")

        with store._lock:
            for name in sorted(names):
                if not _take_back_known(node, store.state, place, name, is_later, first):
                    _say_unknown(store, name)
                _show_around(store, name)
    forget_unnamed_record(node, place)
    return True


def is_question(effect: Any) -> bool:
    from ..ask.step import is_ask
    from .tool import ToolDefinition

    return isinstance(effect, ToolDefinition) and is_ask(effect.provider)


def _containers() -> tuple[type, ...]:
    from .conditional import ConditionalDefinition
    from .dynamic import DynamicDefinition
    from .loop import LoopDefinition
    from .reflector import ReflectorDefinition
    from .use import UseDefinition

    return (
        ConditionalDefinition,
        DynamicDefinition,
        LoopDefinition,
        ReflectorDefinition,
        UseDefinition,
    )


def can_go_on(effect: Any) -> bool:
    """Whether a resumed run can go into *effect*, instead of running it anew."""
    return isinstance(effect, _containers()) and getattr(effect, "resume", None) != "restart"


def note_writer(store: Store, name: Any, place: str | None, *, goes_on: bool = False) -> None:
    """The effect *name* at *place* begins, or *goes_on* where an earlier run left it.

    If the group can write a node again (``start_writes``), its ``meta.writes.<name>``
    says who wrote it last: ``by`` is the place, as in ``meta.unnamed``, and ``n`` the
    order in the group. ``before`` has what was there, the last first, from its ``n``
    ``to`` that of the step that wrote over it, and without a ``node`` if nothing was. It
    keeps what a step that a run can start from has seen: each at the last time that it
    began. Without ``before``, nothing was ever there.

    The steps in a ``flow: tree`` loop without a name have the loop's place, and each name
    is noted once, by the first pass that gets to it.
    """
    place = place or store.noted_at
    if place is None or name not in store.noted:
        return
    with store._lock:
        node = store.record_node
        writes = node["meta"]["writes"]
        head = _of_pass(place)
        last = writes.get(head + name)
        if store.noted_at is not None:
            goes_on = last is not None and not began_again(node, last)
        if goes_on and last is not None and last["by"] == place:
            return
        begun = [
            started_at(node, writes[head + other])
            for other in store.noted
            if head + other in writes
        ]
        n = next_number(store, place)
        nodes = (store.state, *store.branch_of)
        there = next((of[name] for of in nodes if of.get(name) is not None), None)
        entry: dict[str, Any] = {"by": place, "n": n}
        if last or isinstance(there, dict):
            last = last or {"by": None, "n": 0}
            version = {"by": last["by"], "n": last["n"], "to": n}
            if isinstance(there, dict):
                version["node"] = copy.deepcopy(there)
            versions = [version]
            if last["n"]:
                if place != "finally":  # A run can still start from the step before it.
                    begun.remove(started_at(node, last))
                versions += last.get("before", [{"by": None, "n": 0, "to": last["n"]}])
            begun.append(started_at(node, entry))
            entry["before"] = _still_needed(versions, begun, _first_of_open_loops(node, head))
        writes[head + name] = entry


def _still_needed(
    versions: Iterable[Mapping[str, Any]], begun: Collection[int], loops: Collection[int]
) -> list[dict[str, Any]]:
    """Those of *versions* that were there at one of the numbers *begun* or *loops*. One that is
    only kept for a loop is marked, and goes with it: a finished loop leaves what it would
    have left without that."""
    needed = []
    for version in versions:

        def was_there(numbers: Collection[int], v: Mapping[str, Any] = version) -> bool:
            return any(v["n"] < number <= v["to"] for number in numbers)

        if _FOR_LOOP not in version and was_there(begun):
            needed.append(dict(version))
        elif was_there(loops):
            needed.append({**version, _FOR_LOOP: True})
    return needed


def _first_of_open_loops(node: Mapping[str, Any], head: str) -> list[int]:
    """The ``first_n`` of each loop without a name that hasn't ended, in the list whose
    names begin with *head* in ``meta.writes`` of *node*."""
    records = node["meta"].get("unnamed")
    if not isinstance(records, dict):
        return []
    firsts = (
        record.get(FIRST_N)
        for place, record in records.items()
        if isinstance(record, dict) and _of_pass(place) == head
    )
    return [first for first in firsts if type(first) is int]


def end_loop(store: Store, place: str) -> None:
    """The loop without a name at *place* has ended without an error: what was only kept for it
    goes."""
    node = store.record_node
    with store._lock:
        record = node["meta"]["unnamed"][place]
        if record.pop(FIRST_N, None) is None or not has_writes(node):
            return
        head = _of_pass(place)
        loops = _first_of_open_loops(node, head)
        for key, entry in node["meta"]["writes"].items():
            if "before" in entry and _of_pass(key) == head:
                entry["before"] = [
                    v
                    for v in entry["before"]
                    if _FOR_LOOP not in v or any(v["n"] < first <= v["to"] for first in loops)
                ]


def place_order(place: str) -> tuple[float, ...]:
    """For comparing two places of one group: the one that comes later is greater."""
    if place == "finally":
        return (float("inf"),)
    return tuple(float(part) for part in place.split(".") if part.isdigit())


def sort_notes(node: Mapping[str, Any]) -> None:
    """Put what *node* has noted of its branches or passes in their order. They ran at the
    same time, and each noted what it did when it got to it: ``meta.unnamed``, and
    ``meta.writes`` by the last writer."""
    meta = node.get("meta")
    if not isinstance(meta, dict):
        return
    if isinstance(records := meta.get("unnamed"), dict):
        meta["unnamed"] = dict(sorted(records.items(), key=lambda note: _part_of(note[0])))
    if isinstance(writes := meta.get("writes"), dict):
        meta["writes"] = dict(sorted(writes.items(), key=lambda note: _part_of(note[1]["by"])))


def _part_of(place: str) -> float:
    """The number of the branch or pass that *place* is in."""
    number = place.partition(".")[0].removeprefix("iter_")
    return int(number) if number.isdigit() else float("inf")


def take_back(
    node: dict[str, Any],
    nodes: dict[str, Any],
    place: str,
    name: str,
    is_later: Callable[[Mapping[str, Any]], bool],
    begun: int | None = None,
) -> bool:
    """Undo what was written of *name* later than some moment. There is no node if
    there was none. False if the moment is when *begun* began, and what was there then
    isn't known any more."""
    entry = last_write(node, place, name)
    if entry is None or not is_later(entry):
        return True
    writes, key = node["meta"]["writes"], _of_pass(place) + name
    versions = list(entry.get("before", ()))
    while versions and versions[0]["by"] is not None and is_later(versions[0]):
        versions.pop(0)
    if begun is not None and "before" in entry and not (versions and begun <= versions[0]["to"]):
        return False
    last = versions[0] if versions else {"by": None}
    if "node" in last:
        # A copy: the other branches read these notes, and the next step writes to the node.
        nodes[name] = copy.deepcopy(last["node"])
    else:
        nodes.pop(name, None)
    if last["by"] is None:
        del writes[key]
    else:
        writes[key] = {"by": last["by"], "n": last["n"], "before": versions[1:]}
    return True


def _take_back_known(
    node: dict[str, Any],
    nodes: dict[str, Any],
    place: str,
    name: str,
    is_later: Callable[[Mapping[str, Any]], bool],
    begun: int | None = None,
) -> bool:
    """``take_back``, but nothing changes if the state doesn't say any more what was there
    before. Then it returns False."""
    entry = last_write(node, place, name)
    if entry is None or not is_later(entry):
        return True
    versions = entry.get("before")
    if begun is None and versions is not None and not any(
        v["by"] is None or not is_later(v) for v in versions
    ):
        return False
    return take_back(node, nodes, place, name, is_later, begun)


def _say_unknown(store: Store, name: str) -> None:
    from .effect_identity import call_path

    logger.warning(
        "%s: the state doesn't say what this was before the steps that begin again now, so they "
        "find what they had left there themselves. If one of them reads it, run the document "
        "again from its start.",
        call_path(store, name),
    )


def _put_back(
    store: Store,
    place: str | None,
    name: str,
    is_later: Callable[[Mapping[str, Any]], bool],
    since: str | None,
    *,
    has_earlier: bool = False,
) -> None:
    """The step *name* hasn't begun yet: its node is what was there before the *is_later* writes
    to it. The steps in the list that *place* is in come before that, and one of them has the
    name, too, if it *has_earlier*. *since* is ``first_started_at``."""
    node, nodes = store.record_node, store.state
    with store._lock:
        entry = last_write(node, place, name) if place is not None else None
        if entry is None:
            if has_earlier:
                return
            # With `writes`, what isn't in there is from before the group began.
            if since is not None and (place is None or not has_writes(node)):
                _take_away(nodes, name, since)
        elif not is_later(entry):
            return
        elif not _take_back_known(node, nodes, place or "", name, is_later):
            del node["meta"]["writes"][_of_pass(place or "") + name]
            if has_earlier:
                _say_unknown(store, name)
            elif since is not None:
                _take_away(nodes, name, since)
        elif last_write(node, place or "", name) is not None:
            _show_around(store, name)
            return  # An earlier step has the name, too, and what it left counts.
        forget_ends_below(store, {name: nodes.get(name)})
        _show_around(store, name)


def _show_around(store: Store, name: str) -> None:
    """A branch of a tree goes on with copies of its nodes. What it takes back in them, the group
    around it doesn't show any more either."""
    if not store.branch_of or name not in store.branch_of[0]:
        return
    if name in store.state:
        store.branch_of[0][name] = copy.deepcopy(store.state[name])
    else:
        del store.branch_of[0][name]


def _take_away(nodes: dict[str, Any], name: str, since: str) -> None:
    """What the run itself has written of *name* goes, and what was there before *since*,
    when it began, stays. Its own value may have been written over: that isn't known."""
    node = nodes.get(name)
    if isinstance(node, dict) and _loses_all(node, since):
        del nodes[name]


def _loses_all(node: dict[str, Any], since: str) -> bool:
    """Whether nothing is left of *node* without what was written *since* then."""
    meta = node.get("meta")
    meta = meta if isinstance(meta, dict) else {}
    # Both engines write this in UTC, so that their order is the one of the texts. A value that
    # `--set` gave is nothing that the run has written.
    is_own = str(meta.get("created_at") or "") >= since and not meta.get("edited")
    plans = meta.get("iterations")
    if isinstance(plans, list):  # A reflector has no `created_at`.
        is_own = _has_planned(node, since)
        if is_own:
            begins = (at for at, plan in enumerate(plans) if isinstance(plan, dict) and plan.get("i") == 0)
            del plans[max(begins, default=0) :]
            is_own = not plans
    below = _steps_of(node)
    last = node.get("last")
    is_alias = any(node[key] is last for key in below if _PASS.match(key))
    for key in below:
        if (key == "last" and is_alias) or not isinstance(node[key], dict):
            continue
        if _loses_all(node[key], since):
            del node[key]
    if is_alias and not any(node[key] is last for key in _steps_of(node) if _PASS.match(key)):
        del node["last"]
    if is_own:
        if "min_iterations" in meta:  # Of a loop.
            node.pop("collected", None)
        for key in ("value", "meta"):
            node.pop(key, None)
    return not node


def _has_planned(node: Mapping[str, Any], since: str) -> bool:
    """Whether the reflector whose *node* this is has made a plan *since* then."""

    def is_own(node: Any) -> bool:
        meta = node.get("meta") if isinstance(node, dict) else None
        return isinstance(meta, dict) and str(meta.get("created_at") or "") >= since

    below = [node[key] for key in _steps_of(node) if isinstance(node[key], dict)]
    plans = [each[key] for each in below for key in _steps_of(each) if _PASS.match(key)]
    has_ended = any(is_own(each) and each["meta"].get("completed_at") for each in below)
    return has_ended or any(is_own(plan) for plan in plans)


def drop_bad_writes(state: Any) -> None:
    """Remove each ``meta.writes`` in *state* that no run has written so. A state is
    data that somebody can hand over, and what reads ``writes`` counts on its form."""
    stack, seen = [state], set()
    while stack:
        node = stack.pop()
        if not isinstance(node, dict) or id(node) in seen:
            continue
        seen.add(id(node))  # A loop's `last` is one of its passes.
        meta = node.get("meta")
        writes = meta.get("writes") if isinstance(meta, dict) else None
        if isinstance(meta, dict) and "writes" in meta and not _is_writes(writes):
            del meta["writes"]
        elif isinstance(writes, dict):
            stack += [v.get("node") for entry in writes.values() for v in entry.get("before", ())]
        stack += [node[key] for key in node if key not in ("value", "meta")]


def _is_writes(writes: Any) -> bool:
    return isinstance(writes, dict) and all(
        isinstance(key, str) and isinstance(entry, dict) and _is_entry(entry)
        for key, entry in writes.items()
    )


def _is_entry(entry: Mapping[str, Any]) -> bool:
    before = entry.get("before", [])
    if not isinstance(before, list) or not all(isinstance(v, dict) for v in before):
        return False
    newer = _MAX_N
    for version in (entry, *before):
        by, n = version.get("by"), version.get("n")
        to = version.get("to") if version is not entry else _MAX_N
        if type(n) is not int or type(to) is not int or not 0 <= n < to <= newer:
            return False
        if by is None:
            # From before the group began, so it is the first.
            if version is entry or version is not before[-1] or n != 0:
                return False
        elif not isinstance(by, str) or not _PLACE.fullmatch(by) or n == 0:
            return False
        if version is not entry and not isinstance(version.get("node", {}), dict):
            return False
        newer = n
    return True


def nested_record_key(parent: str | None, region: str, index: int) -> str | None:
    """The key of an unnamed ``if``'s or loop's own unnamed child.

    *parent* is the unnamed container's own key, *region* the branch
    (``then``/``else``) or ``body``, so ``1.then.0`` is the first effect of the
    ``then`` branch of the second effect. A container that keeps no record
    (``None``) has no children that keep one.
    """
    return None if parent is None else f"{parent}.{region}.{index}"


def saved_unnamed_record(
    node: Any, key: str | None, *, kind: str, steps: Iterable[str] | None
) -> dict[str, Any] | None:
    """What *node* recorded about the unnamed ``if`` or loop at *key* (#1116).

    None when the record is of something else: after ``--force`` with an
    edited document, another ``if`` or loop can stand at the same place. Its
    *kind* (``if``/``loop``) and the names of its *steps* both have to fit,
    or only the kind if *steps* is None.
    """
    if key is None or not isinstance(node, dict):
        return None
    meta = node.get("meta")
    records = meta.get("unnamed") if isinstance(meta, dict) else None
    record = records.get(key) if isinstance(records, dict) else None
    if not isinstance(record, dict):
        return None
    if record.get("type") != kind or (steps is not None and record.get("steps") != sorted(steps)):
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
    """Drop what an earlier run recorded of unnamed effects, before *node*'s effects
    run anew: all of it, or only the keys that begin with *under* and a dot. If that is
    a pass, also who wrote its nodes."""
    meta = node.get("meta") if isinstance(node, dict) else None
    if not isinstance(meta, dict):
        return
    records = meta.get("unnamed")
    if isinstance(records, dict):
        for key in [k for k in records if under is None or k.startswith(f"{under}.")]:
            del records[key]
        if not records:
            del meta["unnamed"]
    if under is not None and _PASS.match(under):
        for key in writes_of(node, f"{under}."):
            del meta["writes"][f"{under}.{key}"]


def forget_unnamed_record(node: Any, key: str) -> None:
    """Drop the record at *key* in *node*, and those of what is in it."""
    forget_unnamed_records(node, under=key)
    meta = node.get("meta") if isinstance(node, dict) else None
    records = meta.get("unnamed") if isinstance(meta, dict) else None
    if isinstance(meta, dict) and isinstance(records, dict):
        records.pop(key, None)
        if not records:
            del meta["unnamed"]


def forget_ends_below(store: Store, *nodes: Any) -> None:
    """No step in *nodes* has ended: each keeps only what it produced."""
    with store._lock:
        below = [node[key] for node in nodes if isinstance(node, dict) for key in _steps_of(node)]
        while below:
            node = below.pop()
            if isinstance(node, dict):
                node.pop("meta", None)
                below += [node[key] for key in _steps_of(node)]


def _steps_of(node: Mapping[str, Any]) -> list[str]:
    return [key for key in node if key not in ("value", "meta")]


def forget_ends(
    effects: Sequence[Any], first: int, *, store: Store, prefix: str = "", since: str | None
) -> None:
    """A resumed run has to do *effects* from the one at *first* on, whatever is saved of
    them. What an earlier try had left of them goes, or what comes before them now would read
    it (#1276). What was there before the run began stays, but such a node keeps only what
    it produced: the state can be saved before the step begins, and the run that goes on with
    it would take the step for done (#1052).

    *store* and *prefix* are as in ``forget_effects``, or those of an unnamed ``if``. *since* is
    ``first_started_at``."""
    from .dynamic import region_effect_names

    before = region_effect_names(effects[:first])
    place = f"{prefix}{first}"

    def is_later(entry: Mapping[str, Any]) -> bool:
        return place_order(entry["by"]) >= place_order(place)

    with store._lock:
        for name in sorted(region_effect_names(effects[first:])):
            _put_back(store, place, name, is_later, since, has_earlier=name in before)
        for index in range(first, len(effects)):
            forget_unnamed_record(store.record_node, f"{prefix}{index}")


def forget_what_runs_again(
    effects: Sequence[Any],
    *,
    store: Store,
    prefix: str = "",
    runtime_config: Mapping[str, Any],
    first: int | None = None,
) -> None:
    """A resumed run goes on in *effects*: what an earlier try had left of those that run again
    goes before the first one of them begins (``forget_ends``, ``_begins_again``). In a branch or
    a pass, a step finds copies of what is there now, and an ``if`` without a name in there hands
    them on. From the one at *first* on, all of them run again."""
    from .disabled import is_enabled
    from .dynamic import saved_effect_node
    from .report import ReportDefinition

    since, tried_since = first_started_at(runtime_config), try_since(runtime_config)
    for index, effect in enumerate(effects):
        if index == first:
            forget_ends(effects, index, store=store, prefix=prefix, since=since)
            return
        place = f"{prefix}{index}"
        if not is_enabled(effect) or isinstance(effect, ReportDefinition):
            continue  # Neither makes what comes after it run again.
        node = saved_effect_node(effect, store=store, record_key=place)
        if is_over(node, tried_since):
            if tried_since is not None and failure_to_hand_on(effect, node, tried_since):
                return  # Nothing after it runs.
            continue
        forget_ends(effects, index + 1, store=store, prefix=prefix, since=since)
        _begins_again(store, effect, place, runtime_config=runtime_config)
        forget_what_runs_again_in(effect, place, store=store, runtime_config=runtime_config)
        return


def forget_what_runs_again_in(
    effect: Any, place: str, *, store: Store, runtime_config: Mapping[str, Any]
) -> None:
    """The same in the branch that *effect* at *place* had taken, if that is an ``if`` without a
    name. Whether it is taken again is still to be asked: if not, all of it goes."""
    from .conditional import ConditionalDefinition
    from .dynamic import region_effect_names

    if not isinstance(effect, ConditionalDefinition) or effect.name:
        return
    record = saved_unnamed_record(
        store.record_node, place, kind="if", steps=region_effect_names([effect])
    )
    branches = {"then": effect.then_effects, "else": effect.else_effects}
    if record is not None and record.get("branch") in branches:
        branch = record["branch"]
        forget_what_runs_again(
            branches[branch],
            store=store,
            prefix=f"{place}.{branch}.",
            runtime_config=runtime_config,
            first=record.get("next"),
        )


def forget_names(names: Iterable[str], place: str, *, store: Store, since: str | None) -> None:
    """The same for the steps of these *names* which are at *place*, or in what is there: a
    branch of a tree or of an ``if``, or a ``finally:``. No other step of the group has one of
    the names, unless ``meta.writes`` tells about it."""

    def is_later(entry: Mapping[str, Any]) -> bool:
        by = str(entry["by"])
        return by == place or by.startswith(f"{place}.")

    with store._lock:
        for name in sorted(names):
            _put_back(store, place, name, is_later, since)


def forget_shared(names: Iterable[str], *, store: Store, since: str | None) -> None:
    """The same for the *names* that several branches of a tree have. Its node has one of the
    steps of each name. What was there before the tree began is there again, if that is known."""
    node, nodes = store.record_node, store.state
    with store._lock:
        for name in sorted(names):
            entry = last_write(node, "", name)
            if entry is None and since is not None and not has_writes(node):
                _take_away(nodes, name, since)
            elif (entry is None and not has_writes(node)) or not _take_back_known(
                node, nodes, "", name, lambda _: True
            ):
                nodes.pop(name, None)
                if entry is not None:
                    del node["meta"]["writes"][name]
            forget_ends_below(store, {name: nodes.get(name)})


def forget_pass(name: str, steps: Iterable[str], *, store: Store, since: str | None) -> None:
    """The same for the pass *name* of the loop whose node *store* has, with the names of its
    *steps*: it begins again, or the loop no longer has it."""
    node = store.state
    with store._lock:
        nodes = node.get(name)
        if isinstance(nodes, dict):
            of_pass = store.child(name)
            of_pass._record_node = store.record_node
            for step in sorted(steps):
                _put_back(of_pass, f"{name}.", step, lambda _: True, since)
            if not nodes:
                del node[name]
        forget_unnamed_record(node, name)


def forget_effects(
    effects: Sequence[Any], first: int, *, store: Store, prefix: str = ""
) -> None:
    """Drop what an earlier run saved of *effects* from the one at *first* on.

    ``--until`` ended the run before it. The next ``--resume`` asks each node
    whether it finished, and these came from steps that ran again since. *store*
    is that of a group, a named ``if`` or a pass of a named loop; its unnamed
    effects are recorded under *prefix*. What an effect before *first* wrote stays.
    """
    from .dynamic import region_effect_names

    before = region_effect_names(effects[:first])
    place = f"{prefix}{first}"
    node = store.record_node

    def is_later(entry: Mapping[str, Any]) -> bool:
        return place_order(entry["by"]) >= place_order(place)

    with store._lock:
        for name in sorted(region_effect_names(effects[first:])):
            if last_write(node, place, name) is not None:
                take_back(node, store.state, place, name, is_later)
            elif name not in before:
                store.state.pop(name, None)
        for index in range(first, len(effects)):
            forget_unnamed_record(node, f"{prefix}{index}")
