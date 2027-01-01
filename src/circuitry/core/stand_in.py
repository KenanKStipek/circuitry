"""Stand-ins: a run in which some steps don't begin, and have a value all the same.

``cof eval`` runs a document many times to see how often it is right (#1319), and nobody is
to be asked, and nothing paid, each time. So a step can have a stand-in: its node gets that
value, and a mark in ``meta``. Nothing of the step itself happens: no template of it is
rendered, no ``expect`` of it asked, and nothing that is in it runs.

It happens where a document has been compiled, whichever document of the run that is
(:func:`with_stand_ins`): the one that is run, one that a ``use`` runs, and one that a model
has written. There a :class:`StandInDefinition` takes the place of the step, and the text of
the document stays as it is, with its lines, its hash and its messages.

Steps are named as in ``rules:``: a name is every step of that name, a path (``leaving.pay``)
is one. Neither begins with ``prime.``, and the passes of a loop aren't in a path.
"""

from __future__ import annotations

import copy
import re
from collections.abc import Mapping
from dataclasses import dataclass, field, replace
from datetime import datetime, timezone
from typing import TYPE_CHECKING, Any

from ..plugins.capabilities import FS_READ, capabilities_of, tool_capabilities

if TYPE_CHECKING:  # pragma: no cover - typing only
    from .dynamic import DynamicDefinition
    from .store import Store

__all__ = [
    "STAND_INS_KEY",
    "STAND_IN_META_KEY",
    "NeedsStandIn",
    "StandInDefinition",
    "StandIns",
    "path_without_passes",
    "run_stand_in",
    "with_stand_ins",
]

#: Where the run keeps its :class:`StandIns`, for the documents that it compiles later.
#: Set by the run, never by a document.
STAND_INS_KEY = "_stand_ins"
#: In the ``meta`` of a step that had one.
STAND_IN_META_KEY = "stand_in"

_PASS = re.compile(r"iter_\d+")


class NeedsStandIn(RuntimeError):
    """A step that can do something outside came up, and nobody has said that it may."""


@dataclass(frozen=True)
class StandIns:
    #: The values by the name or the path of the step. The first of these that has one for a
    #: step counts, and in it a path before a name.
    values: tuple[Mapping[str, Any], ...] = ()
    #: The steps that may run for real, although they can do something outside.
    real: frozenset[str] = frozenset()
    #: Before the paths of the document that is compiled: the path of the ``use`` that runs it.
    around: str = ""
    #: Gets the path of each step that :class:`NeedsStandIn` was raised for. An ``on_error``
    #: around it may have let the run go on.
    refused: set[str] = field(default_factory=set)

    def inside(self, path: str) -> StandIns:
        """The same for the document that the ``use`` at *path* runs, which begins at the
        top of the state (``effect_identity.call_path``)."""
        return replace(self, around=path_without_passes(path))

    def value_of(self, path: str) -> tuple[bool, Any]:
        """Whether the step at *path* has a stand-in, and which."""
        for values in self.values:
            for known in (path, path.rpartition(".")[2]):
                if known in values:
                    return True, values[known]
        return False, None

    def may_run(self, path: str) -> bool:
        return path in self.real or path.rpartition(".")[2] in self.real

    def lets_run(self, path: str) -> bool:
        """Whether the step at *path* in the state, which can do something outside, begins
        once the run gets to it."""
        parts = path_without_passes(path).split(".")
        around = (".".join(parts[:end]) for end in range(1, len(parts) + 1))
        return self.may_run(".".join(parts)) and not any(self.value_of(each)[0] for each in around)


@dataclass(frozen=True)
class StandInDefinition:
    """In place of a step. Without a stand-in, it is one that must not begin."""

    name: str | None
    #: As in :class:`StandIns`.
    path: str
    value: Any = None
    is_missing: bool = False
    refused: set[str] = field(default_factory=set, compare=False)
    enabled: bool = True


def path_without_passes(path: str) -> str:
    """The path of a step as a person names it, for its path in the state."""
    return ".".join(part for part in path.removeprefix("prime.").split(".") if not _PASS.fullmatch(part))


def can_do_something_outside(effect: Any) -> bool:
    """Whether the compiled step *effect* itself needs more than to read a file, by the table
    that the consent for a document uses (``plugins.capabilities``)."""
    from .conditional import ConditionalDefinition
    from .decision import DECISION_PROVIDER
    from .loop import LoopDefinition
    from .prompt import PromptDefinition
    from .tool import ToolDefinition

    needs: frozenset[str] = frozenset()
    if isinstance(effect, ToolDefinition):
        params = {"model": effect.model, **effect.params}
        needs = tool_capabilities(effect.provider, params, overlaid=effect.params_json is not None)
    elif isinstance(effect, PromptDefinition):
        needs = effect.needs
    elif (isinstance(effect, ConditionalDefinition) and effect.condition.decision is not None) or (
        isinstance(effect, LoopDefinition)
        and effect.while_def is not None
        and effect.while_def.decision is not None
    ):
        needs = capabilities_of(DECISION_PROVIDER)
    return bool(needs - {FS_READ})


def with_stand_ins(root: DynamicDefinition, runtime_config: Mapping[str, Any]) -> DynamicDefinition:
    """*root*, a document that was just compiled, as a run with the stand-ins in
    *runtime_config* runs it. In any other run, it is what it was."""
    stand_ins = runtime_config.get(STAND_INS_KEY)
    if not isinstance(stand_ins, StandIns):
        return root
    return replace(
        root,
        effects=[_replaced(each, stand_ins.around, stand_ins) for each in root.effects],
        finally_effects=[
            _replaced(each, stand_ins.around, stand_ins) for each in root.finally_effects
        ],
    )


def _replaced(effect: Any, around: str, stand_ins: StandIns) -> Any:
    from .conditional import ConditionalDefinition
    from .dynamic import DynamicDefinition
    from .loop import LoopDefinition
    from .reflector import ReflectorDefinition

    name = getattr(effect, "name", None) or None
    path = ".".join(filter(None, (around, name)))
    if name is not None:
        has_one, value = stand_ins.value_of(path)
        if has_one:
            return StandInDefinition(name, path, value)
    may_run = name is not None and stand_ins.may_run(path)
    if not may_run and can_do_something_outside(effect):
        return StandInDefinition(name, path, is_missing=True, refused=stand_ins.refused)

    def each(effects: Any) -> tuple[Any, ...]:
        return tuple(_replaced(one, path, stand_ins) for one in effects)

    if isinstance(effect, DynamicDefinition):
        return replace(
            effect, effects=each(effect.effects), finally_effects=each(effect.finally_effects)
        )
    if isinstance(effect, ConditionalDefinition):
        return replace(
            effect, then_effects=each(effect.then_effects), else_effects=each(effect.else_effects)
        )
    if isinstance(effect, LoopDefinition):
        return replace(effect, body=each(effect.body))
    if isinstance(effect, ReflectorDefinition):
        return replace(effect, inner=replace(effect.inner, effects=each(effect.inner.effects)))
    return effect


def run_stand_in(effect: StandInDefinition, *, store: Store) -> None:
    """What happens where the step would begin."""
    if effect.is_missing:
        effect.refused.add(effect.path)
        raise NeedsStandIn(
            f"{effect.path or 'a condition without a name'} can do something outside of this "
            "run, so it needs a stand-in"
        )
    assert effect.name is not None
    now = datetime.now(timezone.utc).isoformat()
    node = store.ensure_dict(effect.name)
    with store._lock:
        # Nothing stays of the step before, in a loop without a name.
        node.clear()
        node["value"] = None
        node["meta"] = {STAND_IN_META_KEY: True, "created_at": now, "completed_at": None, "error": None}
    store.fire_effect_start(effect.name, node)
    with store._lock:
        # A copy: what reads it in one pass can't change that of the next.
        node["value"] = copy.deepcopy(effect.value)
        node["meta"]["completed_at"] = now
    store.fire_effect_complete(effect.name, node)
