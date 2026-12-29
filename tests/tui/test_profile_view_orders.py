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
from textual.widgets import Select, Static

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
            {"type": "prompt", "name": "only_two", "template": "x"},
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
    "one/stale": {
        "effects": {"gone": {"enabled": False}, "both": {"model": "m"}},
        "persistence": {"backend": "sqlite", "path": "stale.db", "table": "t"},
    },
    "two/fast": {
        "model": "fast-of-two",
        "inputs": {"tone": "calm"},
        "effects": {"only_two": {"provider": "echo"}},
    },
    # `mongo` is a name that a run knows, and that the editor doesn't list.
    "two/alias": {"persistence": {"backend": "mongo", "uri": "mongodb://host"}},
    # Not a profile: it doesn't open.
    "two/slow": {"model": ["a", "list"]},
}

CONFIG = CircuitryConfig(
    default_model="model-of-config", runtime={"adapters": {"echo": {}, "ollama": {}}}
)

#: How many turns of the event loop do for everything that a step sets off: building
#: every panel anew takes about a quarter of them.
TURNS = 300

#: The entry of the list of documents that stands for none.
NOTHING = getattr(Select, "NULL", Select.BLANK)  # Textual 1 calls it BLANK.


def _on_a_step_of_the_document(rng: random.Random) -> list[Step]:
    path = rng.choice(("both", "both", "gate", "gate.if", "gate.deep", "only_two"))
    return rng.choice(
        [
            [("switch", f"fx-enabled-{path}", False)],
            [("switch", f"fx-enabled-{path}", True)],
            [("choose", f"fx-provider-{path}", rng.choice(("ollama", NO_OVERRIDE)))],
            [("choose", f"fx-model-{path}", rng.choice(("model-of-config", NO_OVERRIDE)))],
            [("choose", f"fx-model-{path}", CUSTOM), ("type", f"fx-custom-{path}", "typed")],
        ]
    )


def _on_the_defaults(rng: random.Random) -> list[Step]:
    kind, values = rng.choice(
        [
            ("adapter", ("echo", "ollama", NO_OVERRIDE)),
            ("model", ("model-of-config", "model-of-one", "model-of-two", NO_OVERRIDE)),
        ]
    )
    if rng.random() < 0.3:
        return [
            ("choose", f"profile-{kind}", CUSTOM),
            ("type", f"profile-{kind}-custom", rng.choice(("typed", "echo"))),
        ]
    return [("choose", f"profile-{kind}", rng.choice(values))]


def _on_the_backend(rng: random.Random) -> list[Step]:
    def choose() -> Step:
        backend = rng.choice(("sqlite", "sqlite", "jsonl-file", NO_PERSISTENCE))
        return ("choose", "persistence-backend", backend)

    def type_a_value() -> Step:
        return ("type", f"pers-{rng.choice(('path', 'table', 'uri'))}", rng.choice("ab "))

    return [choose(), type_a_value(), choose(), type_a_value()][rng.randrange(4) :]


def _on_the_rest(rng: random.Random) -> list[Step]:
    name = ("type", "profile-name", rng.choice(("mine", "fast", "other", "not a name")))
    save: Step = rng.choice([("press", "profile-save", None), ("do", "action_save", None)])
    copy: Step = ("press", "profile-save-as", None)
    text = rng.choice(("7", "x", " "))
    profile = rng.choice((NEW_PROFILE, "fast", "fast", "slow", "stale", "alias", "mine"))
    return rng.choice(
        [
            [("choose", "profile-picker", profile)],
            [("choose", "profile-picker", profile)],
            [("type", f"pin-{rng.choice(('topic', 'topic', 'depth', 'tone'))}", text)],
            [name],
            [name, save],
            [save],
            [save, copy],
            [copy, save],
            [("do", "action_drop_orphans", None)],
        ]
    )


def _on_the_document(rng: random.Random) -> list[Step]:
    value = rng.choice(("one", "one", "two", "two", "two", "broken", NOTHING))
    return [("choose", "profile-orchestration", value)]


def _draw(rng: random.Random) -> list[Step]:
    kinds = [
        _on_a_step_of_the_document,
        _on_the_defaults,
        _on_the_backend,
        _on_the_rest,
        _on_the_document,
    ]
    steps: list[Step] = [("choose", "profile-orchestration", rng.choice(("one", "two")))]
    for kind in rng.choices(kinds, (4, 2, 2, 7, 2), k=rng.randint(2, 7)):
        steps += kind(rng)
    return steps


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
    """The widget called ``name`` as it is on the screen now, by what it is for.

    Not one that Textual has begun to take away: it doesn't watch its value any more,
    whatever is done to it. The one that comes in its place is the one to use.
    """
    for widget in screen.query("#body Input, #body Select, #body Switch, #body Button"):
        if _name(widget) == name and widget.is_mounted and not widget._pruning:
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
        if (widget.id or "").startswith("pers-"):
            value = value.strip()  # As the draft has it, so a box that is built anew too.
        shown[_name(widget)] = (value, widget.display)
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
        # Turns rather than `pilot.pause()`, which waits for the clock as well.
        for _ in range(TURNS):
            await asyncio.sleep(0)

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


def _apart(slow: dict[str, Any], fast: dict[str, Any]) -> dict[str, Any]:
    found = {key: (slow[key], fast[key]) for key in slow if slow[key] != fast[key]}
    if "shown" in found:
        a, b = found["shown"]
        found["shown"] = {k: (a.get(k), b.get(k)) for k in {*a, *b} if a.get(k) != b.get(k)}
    return found


def _breath(seed: int) -> Callable[[], int]:
    """Every other row of steps comes with nothing at all in between. In the others each
    is followed by a few turns, so that the program is halfway through its work."""
    if seed % 2 == 0:
        return lambda: 0
    rng = random.Random(seed)
    return lambda: rng.choice((0, 1, 3, 8, 20, 50))


class Orders:
    """Compares hurried rows of steps with the same ones done with pauses."""

    def __init__(self, pilot: Pilot[Any], folder: Path) -> None:
        self._pilot = pilot
        self._folders = (folder / str(n) for n in itertools.count())

    async def differs(self, steps: list[Step], breath: Callable[[], int]) -> dict[str, Any]:
        """What ends otherwise in a hurry: ``{what: (with pauses, in a hurry)}``."""
        return _apart(await self.end(steps, None), await self.end(steps, breath))

    async def end(self, steps: list[Step], breath: Callable[[], int] | None) -> dict[str, Any]:
        return await _do(self._pilot, next(self._folders), steps, breath)

    async def smallest(self, steps: list[Step], seed: int) -> list[Step]:
        """The same failure with every step left out that it doesn't need."""
        for index in reversed(range(len(steps))):
            fewer = steps[:index] + steps[index + 1 :]
            if await self.differs(fewer, _breath(seed)):
                return await self.smallest(fewer, seed)
        return steps


@pytest.mark.parametrize("block", range(8))
def test_steps_in_a_hurry_end_as_with_pauses(run_app: Any, tmp_path: Path, block: int) -> None:
    async def scenario(pilot: Pilot[Any]) -> None:
        orders = Orders(pilot, tmp_path)
        for seed in range(block * 25, block * 25 + 25):
            steps = _draw(random.Random(seed))
            if await orders.differs(steps, _breath(seed)):
                steps = await orders.smallest(steps, seed)
                found = await orders.differs(steps, _breath(seed))
                pytest.fail(f"{seed}: {steps} ends otherwise: {found}")

    run_app(scenario)


#: Two profiles with the same panels, of a document that has just been chosen.
SWITCH: list[Step] = [
    ("choose", "profile-orchestration", "one"),
    ("choose", "profile-picker", "slow"),
    ("choose", "profile-picker", "stale"),
]


#: A backend that is left and chosen again. What its boxes held is gone.
AGAIN: list[Step] = [
    ("choose", "profile-orchestration", "one"),
    ("choose", "profile-picker", "slow"),
    ("choose", "persistence-backend", NO_PERSISTENCE),
    ("choose", "persistence-backend", "sqlite"),
]


def test_a_backend_that_is_chosen_again_while_its_boxes_are_built_has_empty_ones(
    run_app: Any, tmp_path: Path
) -> None:
    async def scenario(pilot: Pilot[Any]) -> dict[int, Any]:
        orders = Orders(pilot, tmp_path)
        slow = await orders.end(AGAIN, None)
        assert slow["shown"]["pers-path"] == ("", True)
        ends = {}
        for n in range(12):
            turns = iter((TURNS, n, 0, 0))  # After each of the steps.
            ends[n] = _apart(slow, await orders.end(AGAIN, turns.__next__))
        return {n: found for n, found in ends.items() if found}

    assert run_app(scenario) == {}


def test_a_choice_counts_at_every_moment_of_the_building(run_app: Any, tmp_path: Path) -> None:
    """Also when the panels for the choice before are just being put on the screen."""

    async def scenario(pilot: Pilot[Any]) -> dict[int, Any]:
        orders = Orders(pilot, tmp_path)
        slow = await orders.end(SWITCH, None)
        ends = {n: _apart(slow, await orders.end(SWITCH, lambda n=n: n)) for n in range(40)}
        return {n: found for n, found in ends.items() if found}

    assert run_app(scenario) == {}
