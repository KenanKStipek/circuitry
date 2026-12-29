#!/usr/bin/env python3
"""Write the guidebook's appendices that follow from the code, and what the
wizard is told of the tools.

    python scripts/generate-guidebook-appendices.py            # rewrite all
    python scripts/generate-guidebook-appendices.py --check    # exit 1 if one is stale

`docs/guidebook/options.md` has every command of `cof` with its options, from
the command line's own definitions. `docs/guidebook/catalog.md` has every tool,
adapter and runtime plugin, from their registries. What a tool or a service is
for is written here, in a few words; one that is in a registry and not in these
tables is an error, and the other way round.

The rules of the wizard (`WIZARD_PRIME_V1` in `src/circuitry/core/primes.py`) have
the same words for each tool. They are written there from here, and the whole text
of the rules into the two orchestrations that send it to a model.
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
from circuitry.plugins.factory import PLUGIN_REGISTRY  # noqa: E402

TOOLS: dict[str, dict[str, str]] = {
    "Values and text": {
        "awk": "runs an `awk` program over text",
        "base64": "encodes and decodes Base64",
        "cel": "computes a value with a CEL expression",
        "clock": "tells the time",
        "diff_patch": "compares two texts, or applies a patch",
        "hash": "computes a checksum",
        "hex": "encodes and decodes hexadecimal",
        "json": "reads, writes and picks from JSON",
        "math": "works out an arithmetic expression",
        "regex": "searches or replaces with a regular expression",
        "sed": "runs a `sed` script over text",
        "uuid": "makes a unique identifier",
        "validate_yaml": "checks a Circuitry document",
    },
    "Files and archives": {
        "7z": "packs and unpacks 7-Zip archives",
        "csv": "reads and writes CSV",
        "fs": "reads, writes, lists and deletes files",
        "gzip": "compresses and expands gzip",
        "tar": "packs and unpacks tar archives",
        "zip": "packs and unpacks zip archives",
    },
    "Code": {
        "docker": "runs `docker`",
        "gh": "runs `gh`, GitHub's command line",
        "git": "runs `git`",
        "kubectl": "runs `kubectl`",
        "linter": "runs `ruff` or `eslint`",
        "pytest": "runs `pytest`",
        "ripgrep": "searches files with `rg`",
    },
    "Programs, agents and other tools": {
        "agent": "gives a task to pi or Claude Code",
        "ask": "asks a question, answered from a file, over stdin or with its default",
        "mcp": "calls a tool on an MCP server",
        "python_eval": "evaluates restricted Python",
        "service": "starts a background process, and stops it",
        "shell": "runs one program from a list of allowed ones",
    },
    "The internet": {
        "http": "sends a request, or downloads a file",
        "playwright": "drives a browser",
        "rss": "reads an RSS or Atom feed",
        "screenshot": "takes a picture of a web page",
        "weather": "looks up the weather",
        "web_fetch": "reads the main text of a web page",
        "web_search": "searches the web",
        "webhook": "posts to a webhook",
        "wikipedia": "reads a Wikipedia article",
        "yt_dlp": "downloads video and audio with `yt-dlp`",
    },
    "Messages and services": {
        "discord": "posts to Discord",
        "email_smtp": "sends an email",
        "gcalendar": "reads and writes Google Calendar",
        "gdrive": "reads and writes Google Drive",
        "github": "uses GitHub's API",
        "jira": "reads and writes Jira",
        "linear": "reads and writes Linear",
        "notion": "reads and writes Notion",
        "slack": "posts to Slack",
    },
    "Databases and storage": {
        "postgres": "runs SQL on Postgres",
        "s3": "lists, gets and puts objects in S3",
        "surrealdb": "queries SurrealDB",
    },
    "Pictures, sound and documents": {
        "comfyui": "makes a picture with ComfyUI",
        "exiftool": "reads and writes metadata of media files",
        "ffmpeg": "converts video and audio",
        "html_extract": "picks parts out of HTML",
        "imagemagick": "edits pictures, and makes one of a PDF's page",
        "mediainfo": "describes a media file",
        "ocr": "reads the text in a picture",
        "pandoc": "converts documents",
        "pdf_extract": "reads the text of a PDF",
        "pdf_render": "makes a PDF of HTML",
        "xml": "reads and queries XML",
    },
    "Meaning and decisions": {
        "embed": "turns text into vectors",
        "rerank": "orders texts by how well they answer",
        "systemone": "makes a typed decision about a piece of state",
        "vector_search": "searches by meaning",
    },
    "This computer and the network": {
        "dns": "looks up a name",
        "env_vars": "reads environment variables",
        "gpg": "encrypts, decrypts, signs and verifies",
        "ping": "checks whether a host answers",
        "port_check": "checks whether a port is open",
        "process_list": "lists the running processes",
        "system_info": "describes the machine",
        "traceroute": "shows the way to a host",
        "whois": "looks up who owns a domain",
    },
}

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

RUNTIME_PLUGINS: dict[str, tuple[str, ...]] = {
    "Store runs in SQL (one schema, seven dialects)": (
        "sqlite", "postgres", "mysql", "mssql", "cockroachdb", "duckdb", "clickhouse",
    ),
    "Store runs as documents or objects": (
        "mongodb", "couchdb", "firestore", "dynamodb", "elasticsearch", "opensearch",
        "surrealdb", "redis", "memcached", "s3", "gcs", "azure_blob", "r2",
    ),
    "Append to a file": ("jsonl_file",),
    "Publish each event": ("kafka", "nats", "rabbitmq"),
    "Send to monitoring": (
        "opentelemetry", "sentry", "datadog", "honeycomb", "prometheus", "loki",
        "cloudwatch",
    ),
}  # fmt: skip

GENERATED = (
    "<!-- Written by scripts/generate-guidebook-appendices.py. Edit it there. -->\n\n"
)

CATALOG_INTRO = """# Catalog

Every tool, adapter and runtime plugin that comes with Circuitry. `cof list --extensions` prints the same lists for the version you have, and `cof doctor` says which of them are ready to use on your computer.

"""

TOOLS_INTRO = """## Tools

A `tool` step names one of these as its `provider`; [Tools](05-tools.md) shows how. The last column is what using the tool can do on your computer, which a document that isn't your own has to ask for: [Trust](12-trust.md#when-you-are-asked) explains it. An empty cell means that the tool needs no permission. A few tools need more for some of their parameters, for instance `fs-read` to read a file. [The reference](../orchestration-reference.md#tool) has the parameters.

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

RUNTIME_PLUGINS_INTRO = """## Runtime plugins

A runtime plugin observes a run and changes nothing about its semantics:

```python
class MyPlugin:
    name = "my-plugin"

    def on_run_start(self, *, state, context): ...
    def on_run_success(self, *, state, context): ...
    def on_run_failure(self, *, state, context, error): ...

    # The last three are optional.
    def on_effect_start(
        self, *, state, context, effect_path, effect_node
    ): ...
    def on_effect_complete(
        self, *, state, context, effect_path, effect_result
    ): ...
    def on_report(self, *, state, context, report): ...
```

`context` carries `run_id`, `orchestration_path`, `dry_run`, `validate_only`, `runtime_config`, and `environment` (`CircuitryConfig.environment`, feeding the persistence plugins' `store_raw` default). The per-effect pair is balanced — an effect that fires one fires the other, failure included — and namespaced through `use` children. A `report` effect fires `on_report` instead of the pair. Plugins register in config (`"plugins": ["my_package.plugins:make_plugin"]`, a `module:attr` that may be a zero-argument factory); a plugin that raises is recorded under `runtime.plugins.events` and never fails the run. The contract version is reported at `runtime.plugins.contract_version`.

"""

RUNTIME_PLUGINS_END = """
The exporters turn the per-effect pair into spans, events, or metrics; the stores turn the run record into rows. None of them touch control flow, which is the point of the protocol: you can add Datadog to a deployment without re-validating a single orchestration. The [Runtime Plugin Catalog](../runtime-plugins.md) has the settings of each, and the [Plugin Extension Guide](../plugins.md) says how to write one.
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


def catalog() -> str:
    _same_names("tools", {n for g in TOOLS.values() for n in g}, set(PLUGIN_REGISTRY))
    _same_names(
        "adapters", {n for g in ADAPTERS.values() for n in g}, set(ADAPTER_REGISTRY)
    )
    shipped = {
        path.stem
        for path in (ROOT / "src" / "circuitry" / "runtime_plugins").glob("*.py")
        if not path.stem.startswith("_")
    }
    _same_names(
        "runtime plugins", {n for g in RUNTIME_PLUGINS.values() for n in g}, shipped
    )

    out = [GENERATED, CATALOG_INTRO, TOOLS_INTRO]
    for group, tools in TOOLS.items():
        rows = []
        for name, purpose in tools.items():
            needs = [c for c in CAPABILITIES if c in capabilities_of(name)]
            rows.append((f"`{name}`", purpose, ", ".join(f"`{c}`" for c in needs)))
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
    out.append(RUNTIME_PLUGINS_INTRO)
    out.append(
        _table(
            ("What they do", "Plugins"),
            [(k, ", ".join(f"`{n}`" for n in v)) for k, v in RUNTIME_PLUGINS.items()],
        )
    )
    out.append(RUNTIME_PLUGINS_END)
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


def tools_by_purpose() -> str:
    """The table of tools as the wizard's rules have it: a paragraph for each
    group. Of a program that goes by its own name, that name says enough."""
    paragraphs = []
    for group, tools in TOOLS.items():
        phrases = [
            name if purpose == f"runs `{name}`" else f"{name} {purpose}"
            for name, purpose in tools.items()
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
