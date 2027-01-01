"""What each tool takes: one table, beside each tool's code.

Every tool's module has a ``PARAMS``, a :class:`ToolParams`, that says what the
tool is for, its modes, and for each parameter its name, what kind of value it
is, what it does, its default, and when it is needed. Everything that tells
about a tool's parameters reads it: ``docs/tools.md``, the tables in
``docs/plugins/``, ``cof info tool:<name>``, ``cof list --extensions --json``,
and ``schema/tool-params.json``, the same table for what isn't Python
(``scripts/generate-tool-params.py`` writes the files).

``tests/plugins/test_tool_params.py`` runs each tool against its table: what
the code reads and the table doesn't have fails, and the other way round.
"""

from __future__ import annotations

import importlib
from dataclasses import dataclass, field
from typing import Any

#: The kinds of values, and how a person says them.
KINDS: dict[str, str] = {
    "text": "text",
    "int": "whole number",
    "number": "number",
    "bool": "true or false",
    "ms": "milliseconds",
    "mapping": "mapping",
    "list": "list",
    "list[text]": "list of texts",
    "list[int]": "list of whole numbers",
    "list[number]": "list of numbers",
    "list[mapping]": "list of mappings",
    "any": "anything",
}

#: The kinds of values that a document can have, for :attr:`Param.takes_too`.
VALUE_KINDS: tuple[str, ...] = ("text", "number", "bool", "date", "list", "mapping", "any")

#: What the text of a parameter can also be, as each has one way to be written
#: as a text: for :attr:`Param.takes_too`.
WRITTEN_AS_TEXT: tuple[str, ...] = ("number", "bool", "date")

#: What the tools are for, in the order that a person reads them.
GROUPS: tuple[str, ...] = (
    "Values and text",
    "Files and archives",
    "Code",
    "Programs, agents and other tools",
    "The internet",
    "Messages and services",
    "Databases and storage",
    "Pictures, sound and documents",
    "Meaning and decisions",
    "This computer and the network",
)

#: The ``default`` of a parameter that has none, as ``None`` can be one.
NO_DEFAULT: Any = object()


@dataclass(frozen=True)
class Mode:
    """One of the things a tool can do."""

    name: str
    #: One sentence.
    about: str


@dataclass(frozen=True)
class When:
    """Another parameter that decides: it has one of *values*, or, without
    *values*, it is there at all."""

    param: str
    values: tuple[Any, ...] = ()
    #: Otherwise the tool refuses the step. Without this, it leaves the
    #: parameter out.
    refused: bool = False


@dataclass(frozen=True)
class Param:
    """One parameter of a tool."""

    name: str
    #: What it can be, from :data:`KINDS`; more than one with `` | `` between.
    kind: str
    #: What it does, in a sentence or two, for someone who sees it first.
    about: str
    #: It has to be there: in every mode that it counts in, or only in these.
    needed: bool | tuple[str, ...] = False
    #: The modes it counts in; empty is all of them.
    modes: tuple[str, ...] = ()
    #: What the tool takes without it, as the code has it.
    default: Any = NO_DEFAULT
    #: The same in words, where it isn't one value.
    default_about: str = ""
    #: The values that are possible, if they are few.
    values: tuple[Any, ...] = ()
    #: Whether upper and lower case are the same in *values*.
    any_case: bool = False
    #: Whether a number, or true or false, can also be a text, as a template
    #: gives it: ``"5"``, ``"false"``.
    text_too: bool = True
    #: The kinds of values, from :data:`VALUE_KINDS`, that the tool takes beside
    #: *kind*, as it makes what it needs of them: ``any`` for all. True or false
    #: can be any, unless *text_too* is false.
    takes_too: tuple[str, ...] | None = None
    #: What becomes of a value that is none of these: the tool leaves it out.
    #: Without this, it refuses the step.
    leaves_out: bool = False
    #: Whether a value of another kind is refused just before the tool is called,
    #: too, whatever way it came: the tool itself would do something else with it.
    #: For a text, an empty list or mapping, ``false`` and 0 are what they are, too:
    #: only an empty text counts as if the parameter weren't there.
    strict: bool = False
    #: How it is written, for the sentence about a value of another kind.
    written: str = ""
    #: Whether a list or a mapping can be meant as JSON text here.
    or_json: bool = False
    #: Whether what is in a list can be of any kind.
    any_entries: bool = False
    #: It only counts then.
    only_with: When | None = None
    #: It has to be there then.
    needed_with: When | None = None
    #: What only a document that you run by its path may set, in a sentence.
    trusted_only: str = ""
    #: The keys of one entry, where an entry is a mapping: ``fields.<name>.<key>``
    #: of a mapping, whose names are the document's own, ``options[0].<key>`` of
    #: a list. An entry of a ``list`` can also be a plain value.
    each: tuple[Param, ...] = ()

    @property
    def kinds(self) -> tuple[str, ...]:
        return tuple(self.kind.split(" | "))

    @property
    def takes_only_text(self) -> bool:
        return self.strict and self.kind == "text" and not self.takes_too

    @property
    def also_takes(self) -> tuple[str, ...]:
        """*takes_too*, or what it is where the table doesn't say it."""
        if self.takes_too is not None:
            return self.takes_too
        return ("any",) if self.kind == "bool" and self.text_too else ()

    def counts_in(self, mode: str | None) -> bool:
        return not self.modes or mode in self.modes

    def needed_in(self, mode: str | None) -> bool:
        if isinstance(self.needed, tuple):
            return mode in self.needed
        return self.needed and self.counts_in(mode)


@dataclass(frozen=True)
class OneOf:
    """Parameters that belong together: a step gives one of them. One that is
    true or false is only given when it is true."""

    #: In the order in which the tool looks for them.
    names: tuple[str, ...]
    #: The modes it is so in; empty is all of them.
    modes: tuple[str, ...] = ()
    #: One of them has to be there.
    needed: bool = True
    #: What becomes of more than one: ``refused``, ``first`` (only the first
    #: one counts), or ``all`` (each of them counts).
    more: str = "refused"
    #: They are names for the same thing.
    same: bool = False

    def counts_in(self, mode: str | None) -> bool:
        return not self.modes or mode in self.modes


@dataclass(frozen=True)
class Refusal:
    """Values that the tool takes, but not in the same step."""

    #: Each of them with the values that it is about. The last one is the one
    #: that the step has to change.
    when: tuple[When, ...]
    #: Why, and what to do instead: one or two whole sentences.
    says: str


@dataclass(frozen=True)
class ToolParams:
    """A tool, and all that a step can give it."""

    #: What it is for, from :data:`GROUPS`.
    group: str
    #: What it does, in one sentence.
    about: str
    #: One short step that uses it, as YAML.
    example: str
    #: Without the one that chooses the mode: :attr:`params` has it.
    takes: tuple[Param, ...] = ()
    modes: tuple[Mode, ...] = ()
    #: The mode of a step that names none; ``None`` when it has to name one.
    default_mode: str | None = None
    #: The parameter that chooses the mode.
    mode_param: str = "mode"
    one_of: tuple[OneOf, ...] = ()
    refusals: tuple[Refusal, ...] = ()
    #: The extra of the package ``circuitry-cof`` that has the libraries it needs.
    extra: str = ""
    #: The libraries it needs, where no extra has just these.
    libraries: tuple[str, ...] = ()
    #: Where a step needs only one of the libraries: which one, by what the step asks for.
    library_for: tuple[tuple[str, str], ...] = ()
    #: The programs it runs: the first one that is there.
    programs: tuple[str, ...] = ()
    #: The environment variables that hold its key.
    keys: tuple[str, ...] = ()
    #: What else it needs, in a sentence or two.
    setup: str = ""
    #: The tool that it is now: this one only goes on working. A list that somebody
    #: chooses a tool from leaves it out.
    old_name_of: str = ""
    #: Whether electricity, the runner in Rust, has it too.
    electricity: bool = False
    #: All of its parameters, the one that chooses the mode first.
    params: tuple[Param, ...] = field(init=False)

    def __post_init__(self) -> None:
        params = self.takes
        if self.modes:
            chooses = Param(
                self.mode_param,
                "text",
                "What to do.",
                needed=self.default_mode is None,
                default=NO_DEFAULT if self.default_mode is None else self.default_mode,
                values=self.mode_names,
                any_case=True,
            )
            params = (chooses, *params)
        object.__setattr__(self, "params", params)

    @property
    def mode_names(self) -> tuple[str, ...]:
        return tuple(mode.name for mode in self.modes)

    def param(self, name: str) -> Param:
        return next(param for param in self.params if param.name == name)


#: The modules that aren't called like their tool.
_MODULES = {"7z": "sevenz", "mcp": "mcp_client", "s3": "s3_tool"}


def params_of(tool: str) -> ToolParams:
    """The table of *tool*, one of ``PLUGIN_REGISTRY``'s names."""
    module = importlib.import_module(f".{_MODULES.get(tool, tool)}", __package__)
    table: ToolParams = module.PARAMS
    return table


def tools_by_group() -> dict[str, dict[str, ToolParams]]:
    """Each tool's table, by what the tools are for."""
    from .factory import PLUGIN_REGISTRY

    tables = {name: params_of(name) for name in sorted(PLUGIN_REGISTRY)}
    return {
        group: {name: table for name, table in tables.items() if table.group == group}
        for group in GROUPS
    }
