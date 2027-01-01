"""``scripts/generate-tool-params.py``: the files that follow from the tools'
tables, and the page of one tool."""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import jsonschema
import pytest

from circuitry import python_libraries
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.plugins.tool_page import (
    adding,
    params_table,
    together,
    tool_brief,
    tool_json,
    tool_markdown,
)
from circuitry.plugins.tool_params import (
    Mode,
    OneOf,
    Param,
    ToolParams,
    When,
    params_of,
)
from circuitry.python_libraries import how_to_add, libraries_of

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = ROOT / "src" / "circuitry" / "schema"


def _load(name: str) -> dict:
    loaded: dict = json.loads((SCHEMA / name).read_text(encoding="utf-8"))
    return loaded


def test_the_generated_files_are_up_to_date() -> None:
    done = subprocess.run(
        [sys.executable, "scripts/generate-tool-params.py", "--check"],
        cwd=ROOT, capture_output=True, text=True, timeout=120, check=False,
    )  # fmt: skip
    assert done.returncode == 0, done.stderr


@pytest.mark.parametrize("version", [(3, 10), (3, 11), (3, 14)])
def test_the_files_are_the_same_whichever_python_writes_them(
    version: tuple[int, int], monkeypatch: pytest.MonkeyPatch
) -> None:
    """DuckDB needs one library more on Python 3.10: that is for the command that adds
    what is missing there, and not for a page that everybody reads."""
    monkeypatch.setattr(python_libraries, "sys", SimpleNamespace(version_info=version))

    assert tool_json(params_of("sql")) == _load("tool-params.json")["tools"]["sql"]
    assert ("pytz" in " ".join(libraries_of("sql"))) is (version < (3, 11))


def test_the_file_for_programs_is_what_its_schema_says() -> None:
    schema = _load("tool-params.schema.json")
    jsonschema.Draft7Validator.check_schema(schema)
    jsonschema.Draft7Validator(schema).validate(_load("tool-params.json"))


def test_the_file_for_programs_has_every_tool_once() -> None:
    written = _load("tool-params.json")
    grouped = [tool for group in written["groups"] for tool in group["tools"]]
    assert sorted(grouped) == sorted(PLUGIN_REGISTRY) == list(written["tools"])
    left = [param for tool in written["tools"].values() for param in tool["params"]]
    kinds = set()
    while left:
        param = left.pop()
        kinds |= {*param["kinds"]}
        left += param.get("each", [])
    assert kinds <= set(written["kinds"])


def test_the_page_of_all_tools_has_a_part_for_each() -> None:
    page = (ROOT / "docs" / "tools.md").read_text(encoding="utf-8")
    assert sorted(re.findall(r"^### (\S+)$", page, re.MULTILINE)) == sorted(PLUGIN_REGISTRY)


TABLE = ToolParams(
    group="Code",
    about="Cuts wood.",
    modes=(Mode("saw", "Cuts it."), Mode("glue", "Puts it together.")),
    default_mode="saw",
    takes=(
        Param("wood", "text | list[text]", "What to cut.", needed=True),
        Param("length", "int", "How long.", modes=("saw",), needed=("saw",)),
        Param("colour", "text", "Of the wood | the paint.", values=("red", "blue"), default="red"),
        Param("paint", "text", "Which paint.", needed_with=When("colour", ("blue",))),
        Param("dry", "bool", "Waits.", only_with=When("paint"), default=False),
        Param("nails", "int", "How many."),
        Param(
            "holes",
            "mapping",
            "Where to drill.",
            each=(
                Param("size", "int", "How wide.", needed=True),
                Param("plugs", "list", "What goes in.", each=(Param("of", "text", "What it is made of."),)),
            ),
        ),
        Param("plugs", "list", "More.", each=(Param("of", "text", "What it is made of."),)),
        Param("screws", "int", "How many.", trusted_only="Not for a guest.", text_too=False),
    ),
    one_of=(OneOf(("nails", "screws"), modes=("glue",)),),
    libraries=("oak[dry]>=2", "ash"),
    programs=("saw", "axe"),
    keys=("SHED_KEY",),
    electricity=True,
    example="\n- {type: tool, provider: wood}\n",
)


def test_a_tools_page_says_all_that_its_table_does() -> None:
    page = tool_markdown("wood", TABLE, level=2, more="There is more.")
    assert page.startswith("## wood\n\nCuts wood.\n\n")
    assert "It needs the libraries `oak[dry]` and `ash`. It runs" in page
    assert "`ash` ([here](#how))." in tool_markdown("wood", TABLE, where=" ([here](#how))")
    assert adding(TABLE) == ["", how_to_add("oak[dry]>=2", "ash")]
    assert "It runs `saw` or `axe`: the first one that is on your computer." in page
    assert "It reads `SHED_KEY` from the environment." in page
    assert "Both `cof` and electricity run it. There is more." in page
    assert "| `glue` | Puts it together. |" in page
    assert "| `mode` | text | all | `saw` | What to do. One of `saw` or `glue`. |" in page
    assert "| `wood` | text or list of texts | all | **an error** | What to cut. |" in page
    assert "| `length` | whole number | `saw` | **an error** in `saw` | How long. |" in page
    assert "| all | `red` | Of the wood \\| the paint. One of `red` or `blue`. |" in page
    assert "| `paint` | text | all | **an error** with `colour: blue` | Which paint. |" in page
    assert "| all | `false` | Waits. Only with `paint`. |" in page
    assert "| all | see below | How many. It can't be a text, so a template can't give it. Not for a guest. |" in page
    assert "In `glue`, exactly one of `nails` or `screws` has to be there." in page
    assert (
        "You choose the names in `holes`. Under each name there can be:\n\n"
        "| Parameter | Value | Without it | What it does |\n| --- | --- | --- | --- |\n"
        "| `size` | whole number | **an error** | How wide. |\n"
    ) in page
    assert page.count("An entry of `plugs` can be a mapping, with:\n\n") == 1
    assert page.count("| `of` | text | nothing | What it is made of. |") == 1
    assert page.endswith("```yaml\n- {type: tool, provider: wood}\n```\n")


def test_what_a_model_gets_of_a_tool_says_all_that_its_table_does() -> None:
    assert tool_brief("wood", TABLE) == """\
wood: Cuts wood.
  mode: saw | glue; without it saw
  wood: text or list of texts; NEEDED. What to cut.
  length: whole number; NEEDED in saw. How long.
  colour: red | blue; without it red. Of the wood | the paint.
  paint: text; NEEDED with colour: blue. Which paint.
  dry: true or false; only with paint; without it false. Waits.
  nails: whole number. How many.
  holes: mapping. Where to drill.
    size: whole number; NEEDED. How wide.
    plugs: list. What goes in.
      of: text. What it is made of.
  plugs: list. More.
    of: text. What it is made of.
  screws: whole number. How many. Not a text or a template. Not for a guest.
  In glue, exactly one of nails or screws has to be there.
  Example:
    - {type: tool, provider: wood}
"""


def test_what_a_model_gets_can_stand_in_a_template() -> None:
    for tool in PLUGIN_REGISTRY:
        assert "{{" not in tool_brief(tool, params_of(tool)), tool


def test_what_a_tool_has_for_programs_has_the_keys_of_an_entry() -> None:
    shown = tool_json(TABLE)
    jsonschema.validate({**_load("tool-params.json"), "tools": {"wood": shown}}, _load("tool-params.schema.json"))
    [holes] = [param for param in shown["params"] if param["name"] == "holes"]
    size, plugs = holes["each"]
    assert size == {"name": "size", "kinds": ["int"], "about": "How wide.", "needed": True}
    assert [key["name"] for key in plugs["each"]] == ["of"]


def test_the_table_of_one_mode_has_what_counts_in_it() -> None:
    table = params_table(TABLE, "glue")
    assert "`wood`" in table
    assert "`length`" not in table and "`mode`" not in table and "Mode" not in table


@pytest.mark.parametrize(
    ("group", "text"),
    [
        (OneOf(("a", "b")), "Exactly one of `a` or `b` has to be there."),
        (
            OneOf(("a", "b"), more="first"),
            "`a` or `b` has to be there. The first one that is there counts.",
        ),
        (OneOf(("a", "b"), more="all"), "`a` or `b` has to be there, or both."),
        (
            OneOf(("a", "b"), more="first", same=True),
            ("`a` or `b` has to be there. They are names for the same thing, "
            "and the first one that is there counts."),
        ),
        (OneOf(("a", "b"), needed=False), "`a` and `b` can't stand in the same step."),
        (
            OneOf(("a", "b"), needed=False, more="first"),
            "Only the first one of `a` and `b` that is there counts.",
        ),
    ],
)
def test_parameters_that_belong_together_are_said_as_such(group: OneOf, text: str) -> None:
    assert together(ToolParams("Code", "Does it.", "", one_of=(group,))) == [text]


def test_a_yes_or_no_that_belongs_together_with_another_counts_when_it_is_true() -> None:
    table = ToolParams(
        "Code", "Does it.", "",
        takes=(Param("a", "text", "A."), Param("b", "bool", "B.")),
        one_of=(OneOf(("a", "b"), needed=False),),
    )  # fmt: skip
    assert together(table) == ["`a` and `b: true` can't stand in the same step."]


def test_a_page_of_the_docs_names_the_modes_itself() -> None:
    for name, mode in (("postgres", "transaction"), ("surrealdb", "upsert")):
        page = (ROOT / "docs" / "plugins" / f"{name}.md").read_text(encoding="utf-8")
        [row] = re.findall(r"^\| `mode` \|.*$", page, re.MULTILINE)
        assert f"`{mode}`" in row


def test_the_file_for_programs_says_what_cant_be_a_text() -> None:
    [strict] = [p for p in _load("tool-params.json")["tools"]["cel"]["params"] if p["name"] == "strict"]
    assert strict["text_too"] is False
