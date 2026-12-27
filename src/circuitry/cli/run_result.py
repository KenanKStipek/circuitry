"""The result that ``cof run`` shows on a terminal when a run ends well (#1040).

The declared ``interface.outputs``, each with its name, or, without any, the
value of the last effect that ran, with its path in the state. A ``finally:``
cleans up, so an effect in one counts only when no other has a value.
"""

from __future__ import annotations

import json
import sys
from collections.abc import Collection
from typing import Any

import yaml  # type: ignore[import-untyped]
from rich.cells import chop_cells
from rich.console import Console

from ..core.disabled import is_disabled_node
from ..core.use import _resolve_dot_path
from ..output import print_text, without_controls
from .runtime_shim import RunResult

#: How many lines of one value are shown, counted as the terminal wraps them.
MAX_LINES = 40


class _ReadableDumper(yaml.SafeDumper):
    """YAML to read: text of several lines as a block, no anchors, and no
    value that it refuses."""

    def ignore_aliases(self, data: Any) -> bool:
        return True


def _represent_text(dumper: yaml.SafeDumper, text: str) -> yaml.Node:
    text = without_controls(text)
    if "\n" not in text:
        return dumper.represent_scalar("tag:yaml.org,2002:str", text)
    # YAML can't write a line that ends in a space as part of a block.
    text = "\n".join(line.rstrip(" ") for line in text.split("\n"))
    return dumper.represent_scalar("tag:yaml.org,2002:str", text, style="|")


_ReadableDumper.add_representer(str, _represent_text)
_ReadableDumper.add_multi_representer(
    object, lambda dumper, value: _represent_text(dumper, str(value))
)


def _is_container(meta: dict[str, Any]) -> bool:
    """Whether *meta* is that of a ``dynamic``, ``loop`` or ``if`` (which alone
    record ``labels``) or of a ``reflector`` (``iterations``): their ``value``
    says how they went, and the results are those of the effects inside."""
    return "labels" in meta or "iterations" in meta


def last_effect_value(
    state: dict[str, Any], *, cleanup: Collection[str] = (), resumed: bool = False
) -> tuple[str, Any] | None:
    """The path and the value of the effect that ended last, of those that
    have a value; one of the *cleanup* names only when there is no other.

    Which one that is, the state itself says (``meta.completed_at``), so it is
    in the branch an ``if`` took and in a loop's last pass. What a ``--state``
    file brought along didn't run in this run; what a *resumed* run kept did.
    """
    last_run = state.get("runtime", {}).get("last_run", {})
    since = "" if resumed else last_run.get("started_at") or ""
    latest: dict[bool, tuple[str, str, Any]] = {}
    seen: set[int] = set()

    def visit(node: Any, path: str, cleans_up: bool) -> None:
        # A loop's `last` is its last `iter_<N>` once more.
        if not isinstance(node, dict) or id(node) in seen or is_disabled_node(node):
            return
        seen.add(id(node))
        meta = node.get("meta")
        if isinstance(meta, dict) and not _is_container(meta):
            # Every effect but a `report` records whether it failed.
            if "error" not in meta or meta["error"]:
                return
            value = node.get("value")
            if value is not None and not (isinstance(value, str) and not value.strip()):
                ended = meta.get("completed_at") or ""
                if ended >= since and ended >= latest.get(cleans_up, ("",))[0]:
                    latest[cleans_up] = (ended, f"{path}.value", value)
                return
            # A `use` without outputs has its child's effects instead.
        for key, child in node.items():
            if key not in ("value", "meta"):
                visit(child, f"{path}.{key}", cleans_up or key in cleanup)

    visit(state.get("prime"), "prime", False)
    last = latest.get(False) or latest.get(True)
    return last and last[1:]


def stopped_step_value(state: dict[str, Any]) -> tuple[str, Any] | None:
    """The path and the value of the step that ``--until`` ended the run after;
    None for any other run, for a group of steps, and for a step without a value."""
    stopped_after = state.get("runtime", {}).get("last_run", {}).get("stopped_after")
    if not stopped_after:
        return None
    node = _resolve_dot_path(state, stopped_after)
    meta = node.get("meta") if isinstance(node, dict) else None
    if not isinstance(meta, dict) or _is_container(meta) or node.get("value") is None:
        return None
    return f"{stopped_after}.value", node["value"]


def _as_text(value: Any) -> str:
    """*value* as a person reads it: text as it is, a list or an object as YAML."""
    if isinstance(value, (dict, list, tuple)):
        text = yaml.dump(
            value,
            Dumper=_ReadableDumper,
            sort_keys=False,
            allow_unicode=True,
            default_flow_style=False,
            width=float("inf"),
        )
    elif isinstance(value, str):
        text = value
    else:
        text = json.dumps(value, default=str)
    # A run that ended well doesn't fail on text the terminal can't encode.
    encoding = sys.stdout.encoding or "utf-8"
    text = text.encode(encoding, "backslashreplace").decode(encoding)
    return without_controls(text).rstrip("\n")


def _first_lines(text: str, *, width: int) -> tuple[str, int]:
    """What of *text* fits in :data:`MAX_LINES` lines of a terminal that is
    *width* wide, and how many more lines there are."""
    shown: list[str] = []
    left = MAX_LINES
    more = 0
    for line in text.split("\n"):
        rows = chop_cells(line, max(width, 2)) or [""]
        if left:
            shown.append("".join(rows[:left]))
        more += max(0, len(rows) - left)
        left = max(0, left - len(rows))
    return "\n".join(shown), more


def print_run_result(console: Console, result: RunResult, *, resumed: bool = False) -> None:
    """Show what the run *result* is of came to; nothing when it has no value."""
    stopped = stopped_step_value(result.state)
    if stopped is not None:
        found = [stopped]
    elif result.declared_outputs:
        found = [
            (name, _resolve_dot_path(result.state, path))
            for name, path in result.declared_outputs.items()
        ]
        if all(value is None for _, value in found):
            return
    else:
        last = last_effect_value(result.state, cleanup=result.cleanup_effects, resumed=resumed)
        if last is None:
            return
        found = [last]

    for name, value in found:
        text, more = _first_lines(_as_text(value), width=console.width)
        console.out()
        console.out(name, style="bold", highlight=False)
        print_text(text)
        if more:
            whole = (
                f"{result.out_path} has everything"
                if result.out_path
                else "--out <file> or --print gives everything"
            )
            lines = "line" if more == 1 else "lines"
            console.out(f"… {more} more {lines}: {whole}", style="dim", highlight=False)
    console.out()
