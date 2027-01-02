#!/usr/bin/env python3
"""Write the guidebook's appendices that follow from the code, and what the
wizard is told of the tools.

    python scripts/generate-guidebook-appendices.py            # rewrite all
    python scripts/generate-guidebook-appendices.py --check    # exit 1 if one is stale

`docs/guidebook/options.md` has every command of `cof` with its options, from
the command line's own definitions. `docs/guidebook/catalog.md` has every tool,
adapter and runtime plugin, from their registries. What a tool is for comes from
its own table (``circuitry.plugins.tool_params``). What an adapter or a runtime
plugin is for is written here, in a few words; one that is in a registry and not
in these tables is an error, and the other way round.

The rules of the wizard (`WIZARD_PRIME_V1` in `src/circuitry/core/primes.py`) have
the same words for each tool. They are written there from here, and the whole text
of the rules into the two orchestrations that send it to a model. `agents/wizard.yml`
gets what every tool takes, too.
"""

from __future__ import annotations

import argparse
import ast
import re
import sys
import textwrap
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
GUIDEBOOK = ROOT / "docs" / "guidebook"
SOURCE = ROOT / "src" / "circuitry"
sys.path.insert(0, str(ROOT / "src"))

from circuitry.adapters.factory import ADAPTER_REGISTRY  # noqa: E402
from circuitry.cli import man_pages  # noqa: E402
from circuitry.default_models import CHOOSES_ITS_OWN_MODEL, DEFAULT_MODELS  # noqa: E402
from circuitry.plugins.capabilities import CAPABILITIES, capabilities_of  # noqa: E402
from circuitry.plugins.tool_page import tool_brief  # noqa: E402
from circuitry.plugins.tool_params import ToolParams, tools_by_group  # noqa: E402
from circuitry.recorders.kinds import kinds_by_group  # noqa: E402

ADAPTERS: dict[str, dict[str, str]] = {
    "On your computer": {
        "llamacpp": "llama.cpp's server",
        "lmstudio": "LM Studio",
        "ollama": "Ollama",
        "tgi": "Text Generation Inference",
        "vllm": "vLLM",
    },
    "At a provider": {
        "ai21": "AI21",
        "anthropic": "Anthropic",
        "azure-openai": "Azure OpenAI",
        "cloudflare-workers-ai": "Cloudflare Workers AI",
        "cohere": "Cohere",
        "databricks": "Databricks",
        "deepseek": "DeepSeek",
        "fireworks": "Fireworks AI",
        "gemini": "Google Gemini",
        "groq": "Groq",
        "huggingface-inference": "Hugging Face Inference",
        "mistral": "Mistral",
        "nvidia-nim": "NVIDIA NIM",
        "openai": "OpenAI",
        "perplexity": "Perplexity",
        "qwen-dashscope": "Qwen, on Alibaba's DashScope",
        "replicate": "Replicate",
        "together": "Together AI",
        "watsonx": "IBM watsonx",
        "xai": "xAI",
    },
    "Through somebody else": {
        "cyberdiner": "a CyberDiner network, which picks who answers",
        "litellm": "LiteLLM",
        "openrouter": "OpenRouter",
    },
    "Through a program you are logged in to": {
        "claude_code": "Claude Code",
        "host_claude": "the Claude session that runs the document over MCP",
        "pi": "pi",
    },
    "For tests": {
        "scripted": "no model: the answers are in a file",
    },
}

GENERATED = (
    "<!-- Written by scripts/generate-guidebook-appendices.py. Edit it there. -->\n\n"
)

CATALOG_INTRO = """# Catalog

Every tool, adapter and recorder that comes with Circuitry. `cof list --extensions` prints the same lists for the version you have, and `cof doctor` says which of them are ready to use on your computer.

"""

TOOLS_INTRO = """## Tools

A `tool` step names one of these as its `provider`; [Tools](05-tools.md) shows how. The last column is what using the tool can do on your computer, which a document that isn't your own has to ask for: [Trust](12-trust.md#when-you-are-asked) explains it. An empty cell means that the tool needs no permission. A few tools need more for some of their parameters, for instance `fs-read` to read a file. [Tools and their parameters](../tools.md) has what each one takes.

"""

ADAPTERS_INTRO = """## Adapters

An adapter carries one call out of the process:

```python
class Adapter(Protocol):
    name: str

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult: ...

    def check(self) -> CheckResult: ...  # before the run
```

`GenerateResult` is `text`, `raw` (the provider's response, verbatim), and optional `tokens_sent` / `tokens_received`. That is the whole contract.

An orchestration written for one runs on another with no edits, because the document never named the adapter — [Configuration](11-configuration.md) did. Adapters declare an optional `list_models()` (what `cof list --models <adapter>` calls) and are registered in `ADAPTER_REGISTRY`; [Adapter Conformance](../adapter-conformance.md) is the checklist for writing one, and the `adapter=` parameter of [`run_orchestration`](19-embedding.md#a-model-of-your-own) is how to use one without registering it.

The last column is the model that is asked for [when nobody chooses one](11-configuration.md#when-nobody-chooses); where the cell is empty, it is `llama3.1:8b`.

"""

#: (Chapter 16 leads to the heading by its old name.)
RECORDERS_INTRO = """## Runtime plugins

These are called **recorders** now. A recorder writes down what every run does, or sends it somewhere. The configuration names the ones that you want, each by its kind, with its settings beside it:

```json
{"runtime": {"record_to": ["jsonl", {"kind": "sqlite", "path": "runs.db"}]}}
```

[Recorders](../recorders.md) has the settings of each kind, and `cof info recorder:<kind>` prints them. A recorder changes nothing in a run, and one that fails doesn't stop it: what went wrong is in the state, under `runtime.plugins.events`.

"""

RECORDERS_END = """
For a place that isn't here, you can [write a recorder of your own](../plugins.md), and name its module: `{"module": "my_package.recorder:Recorder"}`.
"""

OPTIONS_INTRO = """# Commands and options

Every command of `cof`, with its options. [Running](15-running.md) shows the ones you need most. `cof <command> --help` prints the same on your screen, and `cof man <command>` opens the manual page.

"""


def _table(head: tuple[str, ...], rows: list[tuple[str, ...]]) -> str:
    lines = [head, tuple("---" for _ in head), *rows]
    return "".join("| " + " | ".join(line) + " |\n" for line in lines)


def _same_names(kind: str, described: set[str], known: set[str]) -> None:
    if described != known:
        sys.exit(
            f"{kind}: not described here: {sorted(known - described)}, "
            f"described and not there: {sorted(described - known)}"
        )


def _purpose(table: ToolParams) -> str:
    """What the tool does, to go on a line behind its name."""
    return table.about[0].lower() + table.about[1:].removesuffix(".")


def catalog() -> str:
    _same_names(
        "adapters", {n for g in ADAPTERS.values() for n in g}, set(ADAPTER_REGISTRY)
    )
    out = [GENERATED, CATALOG_INTRO, TOOLS_INTRO]
    for group, tools in tools_by_group().items():
        rows = []
        for name, table in tools.items():
            needs = [c for c in CAPABILITIES if c in capabilities_of(name)]
            rows.append((f"`{name}`", _purpose(table), ", ".join(f"`{c}`" for c in needs)))
        out.append(
            f"### {group}\n\n{_table(('Tool', 'What it does', 'Needs'), rows)}\n"
        )
    out.append(ADAPTERS_INTRO)
    for group, adapters in ADAPTERS.items():
        rows = []
        for name, reaches in adapters.items():
            model = DEFAULT_MODELS.get(name)
            if model:
                default = f"`{model}`"
            elif name in CHOOSES_ITS_OWN_MODEL:
                default = "its own choice"
            else:
                default = ""
            rows.append((f"`{name}`", reaches, default))
        out.append(
            f"### {group}\n\n{_table(('Adapter', 'Model from', 'Default'), rows)}\n"
        )
    out.append(RECORDERS_INTRO)
    for group, kinds in kinds_by_group():
        rows = [(f"`{kind.name}`", kind.about) for kind in kinds]
        out.append(f"### {group}\n\n{_table(('Recorder', 'What it does'), rows)}\n")
    out.append(RECORDERS_END.lstrip("\n"))
    return "".join(out)


#: Options, variables and settings (with `: true` or `: false`) in the command line's plain texts.
_CODE = re.compile(
    r"(?<![\w-])--[a-z][a-z-]*|CIRCUITRY_[A-Z_]*[A-Z]|(?<![\w/.])[a-z_]{3,}(?:\.(?:[a-z_][a-z0-9_]{2,}|<\w+>))+(?:: (?:true|false)\b)?"
)


def _prose(text: str) -> str:
    """*text* of the command line as Markdown: one line, options and settings
    as code, and what stands outside of code means nothing to Markdown or to a
    table."""
    text = re.sub(r"\s+", " ", text).strip().replace("|", "\\|")
    text = "".join(
        p if p.startswith("`") else _CODE.sub(r"`\g<0>`", p)
        for p in re.split(r"(`[^`]*`)", text)
    )
    parts = re.split(r"(`[^`]*`)", text)
    return "".join(
        p if p.startswith("`") else re.sub(r"([<>*\[\]])", r"\\\1", p) for p in parts
    )


def _command(path: str, command: Any) -> str:
    about = _prose((command.help or "").split("\f")[0])
    out = [f"## `{path}`\n\n{about}\n\n"]
    context = man_pages._ctx_for(command, path)
    rows = []
    for param in command.params:
        value = man_pages._metavar(param, context)
        if man_pages._is_argument(param):
            name = f"`{value}`"
        else:
            name = ", ".join(
                f"`{flag}`" for flag in man_pages._flag_text(param).split(", ")
            )
            name += f" {value}" if value else ""
        rows.append((name.replace("|", "\\|"), _prose(man_pages._option_help(param))))
    if rows:
        out.append(_table(("Option", "What it does"), rows) + "\n")
    for name, child in getattr(command, "commands", {}).items():
        out.append(_command(f"{path} {name}", child))
    return "".join(out)


def options() -> str:
    root = man_pages._get_root_command()
    commands = getattr(root, "commands", {})
    _same_names("commands", set(man_pages.COMMAND_ORDER), set(commands))
    out = [GENERATED, OPTIONS_INTRO]
    out += [_command(f"cof {name}", commands[name]) for name in man_pages.COMMAND_ORDER]
    return "".join(out).rstrip() + "\n"


def tools_to_choose_from() -> dict[str, dict[str, ToolParams]]:
    """Each tool by its group, without the old names that only go on working."""
    return {
        group: {name: table for name, table in tools.items() if not table.old_name_of}
        for group, tools in tools_by_group().items()
    }


def tools_by_purpose() -> str:
    """The table of tools as the wizard's rules have it: a paragraph for each
    group. Of a program that goes by its own name, that name says enough."""
    paragraphs = []
    for group, tools in tools_to_choose_from().items():
        purposes = {name: _purpose(table) for name, table in tools.items()}
        phrases = [
            name if purpose == f"runs `{name}`" else f"{name} {purpose}"
            for name, purpose in purposes.items()
        ]
        text = f"{group}: {'; '.join(phrases)}.".replace("`", "")
        paragraphs.append(
            textwrap.fill(text, 80, subsequent_indent="  ", break_on_hyphens=False)
        )
    return "\n".join(paragraphs)


def _replaced(pattern: str, text: str, by: str) -> str:
    """*text* with *by* between the two groups of *pattern*, which is there once."""
    new, times = re.subn(
        pattern, lambda found: found[1] + by + found[2], text, flags=re.DOTALL
    )
    if times != 1:
        sys.exit(f"{pattern!r} is there {times} times, not once")
    return new


def wizard_tool_texts() -> dict[str, str]:
    """The declared prompts of the wizard that say what tools there are, and what
    each one takes: only of those that `wanted`, a step of its own, has found."""
    briefs = [
        f"{{{{#{name}}}}}\n{tool_brief(name, table)}\n{{{{/{name}}}}}\n"
        for tools in tools_to_choose_from().values()
        for name, table in tools.items()
    ]
    wanted = "prime.turn.decide.wanted.value"
    return {
        "tools_by_purpose": tools_by_purpose() + "\n",
        "tool_params": f"{{{{#{wanted}}}}}\n{''.join(briefs)}{{{{/{wanted}}}}}\n",
    }


def _with_tool_names(document: str) -> str:
    """The wizard with the names of all tools where it looks for those it needs."""
    names = ", ".join(f"'{name}'" for tools in tools_to_choose_from().values() for name in tools)

    def listed(found: re.Match[str]) -> str:
        lines = textwrap.wrap(f"[{names}]", 80, break_on_hyphens=False)
        return "".join(f"{found[1]}{line}\n" for line in lines) + found[2]

    new, times = re.subn(r"( +)\[[^\[\]]*\]\n( +\.filter\(tool, )", listed, document)
    if times != 2:
        sys.exit(f"the wizard looks for tools {times} times, not twice")
    return new


def wizard_rules() -> dict[Path, str]:
    """The module with the rules, and the two orchestrations with a copy of them."""
    primes = SOURCE / "core" / "primes.py"
    module = _replaced(
        r"(\n=== TOOLS BY PURPOSE ===\n).*?(\n=== TOOL PARAMS ===\n)",
        primes.read_text(encoding="utf-8"),
        tools_by_purpose() + "\n",
    )
    (rules,) = (
        ast.literal_eval(node.value)
        for node in ast.parse(module).body
        if isinstance(node, ast.Assign)
        and ast.unparse(node.targets[0]) == "WIZARD_PRIME_V1"
    )
    written = {primes: module}
    in_wizard = wizard_tool_texts()
    for name in ("wizard", "decompose"):
        path = SOURCE / "curation" / "agents" / f"{name}.yml"
        document = path.read_text(encoding="utf-8")
        found = re.search(r"\n( *)wizard_prime: &wizard_prime \|\n", document)
        if found is None:
            sys.exit(f"{path.name} has no wizard_prime")
        indent = found[1] + "  "
        written[path] = _replaced(
            rf"(\n{found[1]}wizard_prime: &wizard_prime \|\n)(?:{indent}[^\n]*\n|\n)*()",
            document,
            textwrap.indent(rules, indent),
        )
    wizard = SOURCE / "curation" / "agents" / "wizard.yml"
    document = written[wizard]
    for name, text in in_wizard.items():
        document = _replaced(
            rf"(\n  {name}: \|\n)(?:    [^\n]*\n|\n)*()", document, textwrap.indent(text, " " * 4)
        )
    written[wizard] = _with_tool_names(document)
    return written


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--check", action="store_true", help="only say what is stale")
    args = parser.parse_args()
    stale = []
    written = {
        GUIDEBOOK / "catalog.md": catalog(),
        GUIDEBOOK / "options.md": options(),
        **wizard_rules(),
    }
    for path, text in written.items():
        if path.exists() and path.read_text(encoding="utf-8") == text:
            continue
        stale.append(path.name)
        if not args.check:
            path.write_text(text, encoding="utf-8")
    if stale and args.check:
        print(
            f"stale: {', '.join(stale)}. Run python scripts/generate-guidebook-appendices.py",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
