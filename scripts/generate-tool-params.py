#!/usr/bin/env python3
"""Write what follows from the tools' tables of parameters.

    python scripts/generate-tool-params.py            # rewrite what is stale
    python scripts/generate-tool-params.py --check    # exit 1 if something is

Every tool's module has its table, ``PARAMS`` (``circuitry.plugins.tool_params``).
From them come ``src/circuitry/schema/tool-params.json``, for programs that
aren't written in Python; ``docs/tools.md``; and, in the pages in ``PAGES``, what
stands between ``<!-- params: <tool> -->`` and ``<!-- /params -->``. The first
marker can name a mode too, ``<!-- params: service start -->``: then the table
has only what counts in it.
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
- A tool with an extra needs more than Circuitry itself: the text above its table has the command that installs it. `cof doctor` says which tools are ready on your computer.
"""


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
    parts = [INTRO]
    for group, tools in tools_by_group().items():
        names = ", ".join(f"[`{name}`](#{name})" for name in tools)
        parts.append(f"## {group}\n\n{names}\n")
        for name, table in tools.items():
            page = f"plugins/{name}.md"
            more = f"[Its own page]({page}) has more." if (DOCS / page).exists() else ""
            parts.append(tool_markdown(name, table, level=3, more=more))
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


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--check", action="store_true", help="only say what is stale")
    args = parser.parse_args()
    files = {
        ROOT / "src" / "circuitry" / "schema" / "tool-params.json": tools_json(),
        DOCS / "tools.md": tools_page(),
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
