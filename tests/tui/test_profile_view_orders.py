"""Whatever is done in the profile editor, in any order: doing it without waiting ends
as doing it with a pause after each step does (#1074).

The editor builds some of its panels a moment after a choice. A step that is made
before that must not get lost, nor go into another profile. The steps here are drawn
at random, with fixed seeds, and each row of them is done twice on files of its own:
with pauses, and in a hurry. At the end the draft, the files and all that the screen
shows have to be the same.
"""

from __future__ import annotations

import asyncio
import itertools
import random
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
import yaml

pytest.importorskip("textual")

from textual.pilot import Pilot
from textual.widget import Widget
from textual.widgets import Button, Input, Select, Static, Switch

from circuitry.cli.config import CircuitryConfig
from circuitry.tui.launch import OrchestrationChoice
from circuitry.tui.profile_edit import CUSTOM, NO_OVERRIDE
from circuitry.tui.profile_view import NEW_PROFILE, NO_PERSISTENCE, ProfileScreen
from circuitry.tui.screens import VIEWS

#: A step: what is done, to what, and the value.
Step = tuple[str, str, Any]

DOCUMENTS: dict[str, dict[str, Any]] = {
    "one": {
        "name": "one",
        "adapter": "echo",
        "model": "model-of-one",
        "interface": {"inputs": {"topic": {"type": "string"}, "depth": {"type": "number"}}},
        "effects": [
            {"type": "prompt", "name": "both", "template": "x"},
            {
                "type": "conditional",
                "name": "gate",
                "if": {"mode": "cel", "expr": "true"},
                "then": [{"type": "prompt", "name": "deep", "template": "x"}],
            },
        ],
    },
    # It shares an input and a step with the first one, at other places.
    "two": {
        "name": "two",
        "adapter": "echo",
        "model": "model-of-two",
        "interface": {"inputs": {"tone": {"type": "string"}, "topic": {"type": "string"}}},
        "effects": [
            {"type": "prompt", "name": "only-two", "template": "x"},
            {"type": "prompt", "name": "both", "template": "x"},
        ],
    },
    "broken": {"name": "broken", "effects": [{"type": "prompt", "template": "no name"}]},
}

PROFILES: dict[str, dict[str, Any]] = {
    "one/fast": {"model": "fast-of-one", "effects": {"both": {"enabled": False}}},
    "one/slow": {
        "adapter": "echo",
        "inputs": {"topic": "slow", "depth": 3},
        "effects": {"gate.deep": {"model": "deep-model", "provider": "ollama"}},
        "persistence": {"backend": "sqlite", "path": "slow.db"},
    },
    "one/stale": {"effects": {"gone": {"enabled": False}, "both": {"model": "m"}}},
    "two/fast": {
        "model": "fast-of-two",
        "inputs": {"tone": "calm"},
        "effects": {"only-two": {"provider": "echo"}},
    },
    # `mongo` is a name that a run knows, and that the editor doesn't list.
    "two/alias": {"persistence": {"backend": "mongo", "uri": "mongodb://host"}},
}

CONFIG = CircuitryConfig(
    default_model="model-of-config", runtime={"adapters": {"echo": {}, "ollama": {}}}
)

MODELS = [NO_OVERRIDE, CUSTOM, "model-of-config", "model-of-one", "model-of-two"]

#: Every step there is, by how often it is drawn.
STEPS: list[tuple[int, list[Step]]] = [
    (4, [("choose", "profile-orchestration", name) for name in DOCUMENTS]),
    (1, [("choose", "profile-orchestration", Select.NULL if hasattr(Select, "NULL") else Select.BLANK)]),
    (6, [("choose", "profile-picker", n) for n in (NEW_PROFILE, "fast", "slow", "stale", "alias", "mine")]),
    (3, [("type", "profile-name", name) for name in ("mine", "fast", "not a name")]),
    (3, [("choose", "profile-adapter", v) for v in (NO_OVERRIDE, CUSTOM, "echo", "ollama")]),
    (3, [("choose", "profile-model", value) for value in MODELS]),
    (2, [("type", f"profile-{kind}-custom", "typed") for kind in ("adapter", "model")]),
    (3, [("choose", "persistence-backend", v) for v in (NO_PERSISTENCE, "sqlite", "jsonl-file")]),
    (3, [("type", f"pers-{key}", text) for key in ("path", "table") for text in ("a", "")]),
    (3, [("type", f"pin-{n}", text) for n in ("topic", "depth", "tone") for text in ("7", "x", "")]),
    (
        6,
        [
            step
            for path in ("both", "gate", "gate.if", "gate.deep", "only-two")
            for step in (
                ("switch", f"fx-enabled-{path}", False),
                ("switch", f"fx-enabled-{path}", True),
                ("choose", f"fx-provider-{path}", "ollama"),
                ("choose", f"fx-provider-{path}", NO_OVERRIDE),
                ("choose", f"fx-model-{path}", CUSTOM),
                ("choose", f"fx-model-{path}", "model-of-config"),
                ("type", f"fx-custom-{path}", "typed"),
            )
        ],
    ),
    (3, [("press", "profile-save", None)]),
    (2, [("do", "action_save", None)]),
    (2, [("press", "profile-save-as", None)]),
    (2, [("do", "action_drop_orphans", None)]),
]


def _draw(rng: random.Random) -> list[Step]:
    groups = [steps for _, steps in STEPS]
    weights = [weight for weight, _ in STEPS]
    drawn = rng.choices(groups, weights, k=rng.randint(2, 9))
    return [("choose", "profile-orchestration", "one"), *(rng.choice(steps) for steps in drawn)]


def _files(folder: Path) -> None:
    for name, document in DOCUMENTS.items():
        (folder / name / "profiles").mkdir(parents=True)
        text = yaml.safe_dump(document, sort_keys=False)
        (folder / name / "document.yml").write_text(text, encoding="utf-8")
    for name, profile in PROFILES.items():
        document_name, _, stem = name.partition("/")
        path = folder / document_name / "profiles" / f"{stem}.yml"
        path.write_text(yaml.safe_dump(profile), encoding="utf-8")
    (folder / "neutral").mkdir()


def _widget(screen: ProfileScreen, name: str) -> Any:
    """The widget called ``name`` as it is on the screen now, by what it is for."""
    for widget in screen.query("#body Input, #body Select, #body Switch, #body Button"):
        if _name(widget) == name and widget.is_mounted and widget.is_attached:
            return widget
    return None


def _name(widget: Widget) -> str:
    kind, _, _ = (widget.id or "").rpartition("-")
    about = getattr(widget, "about", None)
    if about is None:
        return widget.id or ""
    return f"{kind}-{getattr(about, 'path', about)}"


async def _take(screen: ProfileScreen, step: Step, settle: Callable[[], Any]) -> None:
    """Do ``step`` as somebody at the screen can: to what is there, with what it offers."""
    what, name, value = step
    if what == "do":
        getattr(screen, name)()
        return
    widget = _widget(screen, name)
    if widget is None:
        # Nobody can use what isn't there yet.
        await settle()
        widget = _widget(screen, name)
    if widget is None or widget.disabled or not widget.display:
        return
    if what == "press":
        widget.press()
    elif what != "choose" or value in [offered for _, offered in widget._options]:
        widget.value = value


def _end(screen: ProfileScreen, folder: Path) -> dict[str, Any]:
    """The draft, the files, and what the screen shows."""
    shown: dict[str, Any] = {}
    for widget in screen.query("#body Input, #body Select, #body Switch"):
        value: Any = widget.value  # type: ignore[attr-defined]
        if isinstance(widget, Select) and value == CUSTOM:
            # An empty box says as much as no choice does.
            value = NO_OVERRIDE
        elif isinstance(widget, Input) and not widget.display:
            value = ""
        shown[_name(widget)] = value
    for panel in ("profile-orphans", "profile-effects"):
        texts = screen.query(f"#{panel} Static").results(Static)
        shown[panel] = [str(text.render()) for text in texts if text.id is None]
    picker = screen.query_one("#profile-picker", Select)
    shown["profiles"] = [value for _, value in picker._options]
    shown["mark"] = str(screen.query_one("#profile-dirty", Static).render())
    return {
        "name": screen.draft.name,
        "draft": screen.draft.to_mapping(),
        "dirty": screen.draft.dirty,
        "shown": shown,
        "files": {
            str(path.relative_to(folder)): path.read_text(encoding="utf-8")
            for path in sorted(folder.rglob("*.yml"))
        },
    }


async def _do(
    pilot: Pilot[Any], folder: Path, steps: list[Step], breath: Callable[[], int] | None
) -> dict[str, Any]:
    """Do ``steps`` on files in ``folder``, and say how it ends. Between two steps the
    program gets as many turns as ``breath`` says; without one, all that it needs."""
    _files(folder)
    choices = [
        OrchestrationChoice(name, name, folder / name / "document.yml", "local")
        for name in DOCUMENTS
    ]
    spec = next(spec for spec in VIEWS if spec.slug == "profiles")
    screen = ProfileScreen(spec, config=CONFIG, choices=choices, cwd=folder / "neutral")

    async def settle() -> None:
        for _ in range(3):
            await pilot.pause()

    await pilot.app.push_screen(screen)
    await settle()
    for step in steps:
        await _take(screen, step, settle)
        if breath is None:
            await settle()
        else:
            for _ in range(breath()):
                await asyncio.sleep(0)
    await settle()
    end = _end(screen, folder)
    pilot.app.pop_screen()
    await pilot.pause()
    return end


class Orders:
    """Compares hurried rows of steps with the same ones done with pauses."""

    def __init__(self, pilot: Pilot[Any], folder: Path) -> None:
        self._pilot = pilot
        self._folders = (folder / str(n) for n in itertools.count())

    async def differs(self, steps: list[Step], seed: int | None) -> dict[str, Any]:
        """What ends otherwise in a hurry: ``{what: (with pauses, in a hurry)}``.

        With no ``seed`` the steps come with nothing at all in between, else each is
        followed by a few turns of the program, so that it is halfway through its work.
        """
        rng = random.Random(seed)
        breath = (lambda: 0) if seed is None else (lambda: rng.choice((0, 1, 3, 8, 20, 50)))
        slow = await _do(self._pilot, next(self._folders), steps, None)
        fast = await _do(self._pilot, next(self._folders), steps, breath)
        found = {key: (slow[key], fast[key]) for key in slow if slow[key] != fast[key]}
        if "shown" in found:
            a, b = found["shown"]
            found["shown"] = {k: (a.get(k), b.get(k)) for k in {*a, *b} if a.get(k) != b.get(k)}
        return found

    async def smallest(self, steps: list[Step], seed: int | None) -> list[Step]:
        """The same failure with every step left out that it doesn't need."""
        for index in reversed(range(len(steps))):
            fewer = steps[:index] + steps[index + 1 :]
            if await self.differs(fewer, seed):
                return await self.smallest(fewer, seed)
        return steps


@pytest.mark.parametrize("block", range(4))
def test_steps_in_a_hurry_end_as_with_pauses(run_app: Any, tmp_path: Path, block: int) -> None:
    async def scenario(pilot: Pilot[Any]) -> None:
        orders = Orders(pilot, tmp_path)
        for number in range(block * 50, block * 50 + 50):
            steps = _draw(random.Random(number))
            seed = number if number % 2 else None
            if await orders.differs(steps, seed):
                steps = await orders.smallest(steps, seed)
                pytest.fail(f"{number}: {steps} ends otherwise: {await orders.differs(steps, seed)}")

    run_app(scenario)
