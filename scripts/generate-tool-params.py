#!/usr/bin/env python3
"""Write what follows from the tables of the tools, and from that of the recorders.

    python scripts/generate-tool-params.py            # rewrite what is stale
    python scripts/generate-tool-params.py --check    # exit 1 if something is

Every tool's module has its table, ``PARAMS`` (``circuitry.plugins.tool_params``).
From them come ``src/circuitry/schema/tool-params.json``, for programs that
aren't written in Python; ``docs/tools.md``; and, in the pages in ``PAGES``, what
stands between ``<!-- params: <tool> -->`` and ``<!-- /params -->``. The first
marker can name a mode too, ``<!-- params: service start -->``: then the table
has only what counts in it.

The recorders have one table, ``circuitry.recorders.kinds``. From it come
``src/circuitry/schema/recorders.json``, and what stands between the two markers in
``docs/recorders.md``.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
sys.path.insert(0, str(ROOT / "src"))

from circuitry.plugins.tool_page import (  # noqa: E402
    entries,
    params_table,
    together,
    tool_json,
    tool_markdown,
)
from circuitry.plugins.tool_params import (  # noqa: E402
    GROUPS,
    KINDS,
    params_of,
    tools_by_group,
)
from circuitry.python_libraries import libraries_of, without_version  # noqa: E402
from circuitry.recorders.kinds import VALUES, kinds_by_group  # noqa: E402
from circuitry.recorders.page import recorder_json, recorder_markdown  # noqa: E402

#: The pages with a tool's table between two markers.
PAGES = (DOCS / "orchestration-reference.md", *sorted((DOCS / "plugins").glob("*.md")))

INTRO = """# Tools

<!-- Written by scripts/generate-tool-params.py from the tools' own tables. Change those, not this page. -->

Every tool that comes with Circuitry, with what a step can give it. `cof info tool:<name>` prints one of them on your screen, for the version that you have.

A `tool` step names its tool as `provider`, and what it gives the tool stands under `params`:

```yaml
- type: tool
  name: notes
  provider: fs
  params:
    mode: read
    path: notes.txt
```

The result is then at `prime.notes.value`. [The reference](orchestration-reference.md#tool) has what every `tool` step can have, whichever tool it names.

How to read the tables:

- Some tools can do several things. The parameter `mode` chooses one of them. The column "Mode" says where a parameter counts; elsewhere the tool doesn't look at it.
- "Without it" is what you get when you leave the parameter out: **an error**, or the value that the tool then takes.
- A number, and `true` or `false`, can also be a text, as a template gives it: `limit: "{{input.limit}}"`. A few parameters of `cel` and `ask` can't be a text: their row says so, and a text there is an error.
- A template always gives a text. To pass a list or a mapping from another step, write `{from: <path>}`, such as `ids: {from: prime.names.value}`: [Params by reference](orchestration-reference.md#params-by-reference).
- `cof check` compares every step with these tables, and a run does it before its first step: [what it says, and when](orchestration-reference.md#tool-params-checked).
- Some tools need a library that doesn't come with Circuitry: the text above the table names it. `cof doctor` says which tools are ready on your computer.

## How to add a library

A library has to be in the same environment as `cof`. Wherever `cof` tells you that one is missing, it also has the command for your computer: copy it, and run your document again. `cof info tool:<name>` has the command, too.

By hand, it depends on how `cof` was installed. With `duckdb`, for example:

| How `cof` was installed | How to add `duckdb` |
| --- | --- |
| With [our installer](../README.md#install-and-run), or with pipx | `pipx inject circuitry-cof duckdb` |
| In an environment of your own, or from a checkout | `/path/to/that/python -m pip install duckdb` |
| As a tool of uv | `uv tool install <what you installed cof from> --with duckdb` |

- `pip install duckdb` alone puts the library somewhere else, where `cof` doesn't see it.
- A name with brackets goes into quotes: `"psycopg[binary]"`.
- You can name several libraries at once. This adds what most of the small tools need:

  ```sh
  pipx inject circuitry-cof {small}
  ```

- uv takes out everything that its command doesn't name, so name what you have added before as well, each with a `--with`. The command that `cof` shows does that. If it shows you two, run the first, and then ask `cof` again.
- The tools `playwright` and `screenshot` also need a browser. The same Python gets it, once: `/path/to/that/python -m playwright install chromium`. `cof info tool:playwright` has the whole command.
"""


#: Behind what a tool needs.
HOW_TO_ADD = " ([how to add a library](#how-to-add-a-library))"


def tools_json() -> str:
    groups = tools_by_group()
    everything = {
        "$schema": "./tool-params.schema.json",
        "schema_version": "1",
        "kinds": KINDS,
        "groups": [{"name": group, "tools": list(groups[group])} for group in GROUPS],
        "tools": {
            name: tool_json(table)
            for name, table in sorted((n, t) for tools in groups.values() for n, t in tools.items())
        },
    }
    return json.dumps(everything, indent=2, ensure_ascii=False) + "\n"


def tools_page() -> str:
    small = " ".join(without_version(library) for library in libraries_of("tools", for_a_text=True))
    parts = [INTRO.replace("{small}", small)]
    for group, tools in tools_by_group().items():
        names = ", ".join(f"[`{name}`](#{name})" for name in tools)
        parts.append(f"## {group}\n\n{names}\n")
        for name, table in tools.items():
            page = f"plugins/{name}.md"
            more = f"[Its own page]({page}) has more." if (DOCS / page).exists() else ""
            parts.append(tool_markdown(name, table, level=3, more=more, where=HOW_TO_ADD))
    return "\n".join(parts)


_BETWEEN = re.compile(r"(<!-- params: (\w+)(?: (\w+))? -->\n).*?(<!-- /params -->)", re.DOTALL)


def with_tables(text: str) -> str:
    """*text* with the table of each tool that it has markers for."""

    def table(found: re.Match[str]) -> str:
        start, tool, mode, end = found.groups()
        params = params_of(tool)
        parts = [params_table(params, mode).rstrip("\n"), *([] if mode else [*together(params), *entries(params)])]
        return f"{start}\n" + "\n\n".join(parts) + f"\n\n{end}"

    return _BETWEEN.sub(table, text)


def recorders_json() -> str:
    groups = dict(kinds_by_group())
    everything = {
        "schema_version": "1",
        "kinds": VALUES,
        "groups": [{"name": name, "recorders": [kind.name for kind in kinds]} for name, kinds in groups.items()],
        "recorders": {kind.name: recorder_json(kind) for kinds in groups.values() for kind in kinds},
    }
    return json.dumps(everything, indent=2, ensure_ascii=False) + "\n"


_RECORDERS = re.compile(r"(<!-- recorders:start -->\n).*?(<!-- recorders:end -->)", re.DOTALL)


def with_recorders(text: str) -> str:
    """The page of the recorders, with each of them as the table has it."""
    parts = []
    for group, kinds in kinds_by_group():
        names = ", ".join(f"[`{kind.name}`](#{kind.name})" for kind in kinds)
        parts.append(f"### {group}\n\n{names}\n")
        parts += [recorder_markdown(kind, level=4) for kind in kinds]
    return _RECORDERS.sub(lambda found: f"{found[1]}\n{chr(10).join(parts)}\n{found[2]}", text)


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--check", action="store_true", help="only say what is stale")
    args = parser.parse_args()
    files = {
        ROOT / "src" / "circuitry" / "schema" / "tool-params.json": tools_json(),
        DOCS / "tools.md": tools_page(),
        ROOT / "src" / "circuitry" / "schema" / "recorders.json": recorders_json(),
        DOCS / "recorders.md": with_recorders((DOCS / "recorders.md").read_text(encoding="utf-8")),
        **{page: with_tables(page.read_text(encoding="utf-8")) for page in PAGES},
    }
    stale = []
    for path, text in files.items():
        if path.exists() and path.read_text(encoding="utf-8") == text:
            continue
        stale.append(str(path.relative_to(ROOT)))
        if not args.check:
            path.write_text(text, encoding="utf-8")
    if stale and args.check:
        print(
            f"stale: {', '.join(stale)}. Run python scripts/generate-tool-params.py",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
