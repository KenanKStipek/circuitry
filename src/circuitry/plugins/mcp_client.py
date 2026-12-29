"""MCP client tool plugin — call tools on external MCP servers.

Connects to Model Context Protocol servers declared in runtime config and
invokes their tools from orchestrations. This is the client-side complement
to ``circuitry-mcp`` (which exposes circuitry itself AS an MCP server).

Server connections are declared under ``runtime.plugins.mcp.servers`` —
like adapters they are named, referenced from YAML by name only, and
credential-bearing fields (``env`` values, ``Authorization`` headers) are
redacted by the existing serialization redaction before any state artifact
is written to disk::

    {
      "runtime": {
        "plugins": {
          "mcp": {
            "servers": {
              "github": {
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-github"],
                "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "..."}
              },
              "internal": {
                "url": "https://mcp.example.com/mcp",
                "headers": {"Authorization": "Bearer ..."}
              }
            }
          }
        }
      }
    }

Transport is inferred from the config shape: ``command`` → stdio
(subprocess), ``url`` → streamable HTTP. An explicit ``transport`` field
(``stdio`` | ``http`` | ``sse``) is also accepted for the ambiguous cases.

``list_tools`` returns the server's whole tool catalog, every page of it, so
orchestrations can discover capabilities at runtime (e.g. feed them to a
reflector).

``parse: auto`` prefers the server's structured content when present, else tries
to parse the joined text content as a JSON object or array, else falls back to
the raw text: structured, then JSON in the text, then the text. Bare JSON
scalars (numbers, booleans, ``null``, quoted strings) in text are left as text,
since a text-only reply is otherwise indistinguishable from a plain string.
MCP's structured content has to be an object, so servers wrap a plain return
value (a string, a number, a list) as ``{"result": ...}``; ``auto`` takes it out
again. ``raw.structured`` has what the server sent. ``json`` force-parses the
text content; on an ``is_error`` response it returns ``value: None`` instead of
raising when the text isn't JSON (the error is still surfaced via
``stderr``/``ok``). ``text`` always returns the raw joined text.

ToolResult shape:
  - ``value``: structured content, parsed JSON, or text per ``parse``; for
    ``list_tools`` a list of ``{name, description, input_schema}``.
  - ``raw``: ``{server, tool, transport, operation, is_error, content,
    structured}``.
  - ``stdout``: ``None``. ``stderr``: the error text when the server flags
    ``is_error`` (surfaced rather than raised — let the orchestration decide,
    mirroring the http plugin's 4xx/5xx policy).
  - ``exit_code``: always ``None`` — this plugin spawns no process (stdio
    MCP servers are a session, not a one-shot exec). The ``is_error`` signal
    lands on ``ToolResult.ok``, not here.

Lifecycle: one fresh connection per call (subprocess spawn for stdio).
Deliberately simple — it is correct and thread-safe under tree flow, where
effects execute on a ThreadPoolExecutor. A per-run session cache is a
future optimization if stdio spawn overhead matters.

Fields of the SDK's own objects are read as plain attributes, never through
``getattr`` with a default: a field the SDK renames then fails the effect,
where a default would hide it (#1014).
"""

from __future__ import annotations

import asyncio
import importlib.util
import json as _json
import logging
import shutil
from collections.abc import AsyncIterator, Coroutine
from contextlib import asynccontextmanager
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any

from .. import http_conventions
from ..core.output_limit import held_to_limit
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams

if TYPE_CHECKING:
    from mcp import ClientSession
    from mcp.types import CallToolResult, ContentBlock, Tool

#: How many pages of tools ``list_tools`` reads before it gives up: a server
#: that never ends its list would otherwise keep it busy for the whole budget.
_MAX_TOOL_PAGES = 1000

_TRANSPORTS = ("stdio", "http", "sse")

logger = logging.getLogger(__name__)


def resolve_transport(cfg: dict[str, Any]) -> str:
    """Return the transport for a server config, validating its shape.

    ``transport`` may be set explicitly (``stdio`` | ``http`` | ``sse``;
    ``streamable_http`` is accepted as an alias of ``http``). Otherwise it
    is inferred: ``command`` → stdio, ``url`` → http.
    """
    explicit = cfg.get("transport")
    if explicit is not None:
        transport = str(explicit).strip().lower()
        if transport == "streamable_http":
            transport = "http"
        if transport not in _TRANSPORTS:
            raise ValueError(
                f"Unknown MCP transport: {explicit!r}. "
                f"Supported: {', '.join(_TRANSPORTS)}."
            )
    elif cfg.get("command"):
        transport = "stdio"
    elif cfg.get("url"):
        transport = "http"
    else:
        raise ValueError(
            "MCP server config requires 'command' (stdio subprocess) "
            "or 'url' (streamable HTTP)."
        )

    if transport == "stdio" and not cfg.get("command"):
        raise ValueError("MCP transport 'stdio' requires 'command'.")
    if transport in ("http", "sse") and not cfg.get("url"):
        raise ValueError(f"MCP transport {transport!r} requires 'url'.")
    return transport


def _text_of(block: ContentBlock) -> str | None:
    return block.text if block.type == "text" else None


def _without_wrapper(structured: dict[str, Any]) -> Any:
    """The value a server wrapped as ``{"result": value}`` because structured
    content can't be anything but an object, else *structured* itself. An
    object under ``result`` needed no wrapper, so it is the tool's own."""
    if set(structured) == {"result"} and not isinstance(structured["result"], dict):
        return structured["result"]
    return structured


def _describe_tool(tool: Tool) -> dict[str, Any]:
    return {
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.input_schema,
    }


async def _list_all_tools(session: ClientSession) -> list[Tool] | None:
    """The tools of every page, or ``None`` if the list doesn't end. It isn't
    an exception, which the session's task group would wrap in one of its own."""
    from mcp.types import PaginatedRequestParams

    tools: list[Tool] = []
    cursor: str | None = None
    for _ in range(_MAX_TOOL_PAGES):
        page = await session.list_tools(params=PaginatedRequestParams(cursor=cursor))
        tools.extend(page.tools)
        cursor = page.next_cursor
        if cursor is None:
            return tools
    return None


def _run_coroutine(coro: Coroutine[Any, Any, Any]) -> Any:
    """Run a coroutine to completion from sync code.

    ``asyncio.run`` per invocation keeps the plugin thread-safe under tree
    flow (each worker thread gets its own event loop). If a loop is already
    running in this thread (embedding scenarios), fall back to a dedicated
    thread so we never call ``asyncio.run`` inside a running loop.
    """
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        return asyncio.run(coro)
    from concurrent.futures import ThreadPoolExecutor

    with ThreadPoolExecutor(max_workers=1) as pool:
        return pool.submit(asyncio.run, coro).result()


PARSE_MODES = ("auto", "json", "text")

PARAMS = ToolParams(
    group="Programs, agents and other tools",
    about="Calls a tool on an MCP server.",
    mode_param="operation",
    modes=(
        Mode("call", "Calls one of the server's tools."),
        Mode("list_tools", "Gives the tools that the server has, each with what it takes."),
    ),
    default_mode="call",
    takes=(
        Param("server", "text", "Which server, by its name in your config.", needed=True),
        Param("tool", "text", "Which of the server's tools.", modes=("call",), needed=True),
        Param("arguments", "mapping", "What the server's tool takes, by name.", modes=("call",), default_about="none"),
        Param("parse", "text", "How to read the answer: `json`, `text`, or `auto`, which takes data when there is some and text otherwise.", modes=("call",), values=PARSE_MODES, any_case=True, default="auto"),
        Param("fail_on_error", "bool", "Fails the step when the server says that its tool failed. With `false` the step goes on, and `meta.raw.is_error` says it.", modes=("call",), default=True),
    ),
    extra="mcp",
    setup="The server has to be in your config, under `runtime.plugins.mcp.servers`.",
    example="""
- type: tool
  name: issues
  provider: mcp
  params:
    server: github
    tool: search_issues
    arguments:
      q: "is:open label:bug"
""",
)


@dataclass(frozen=True)
class McpPlugin:
    servers: dict[str, Any] = field(default_factory=dict)
    name: str = "mcp"
    #: Whether the document isn't its user's own: it isn't told which servers
    #: they have.
    limited: bool = False

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        server_name = params.get("server")
        if not isinstance(server_name, str) or not server_name.strip():
            raise ValueError(
                "McpPlugin requires params['server'] as a non-empty string "
                "naming a server under runtime.plugins.mcp.servers."
            )
        server_name = server_name.strip()

        cfg = self.servers.get(server_name)
        if not isinstance(cfg, dict):
            names = ", ".join(sorted(self.servers)) or "(none)"
            configured = "" if self.limited else f"Configured servers: {names}. "
            raise ValueError(
                f"Unknown MCP server: {server_name!r}. {configured}Declare servers "
                "under runtime.plugins.mcp.servers in config.json."
            )
        transport = resolve_transport(cfg)

        operation = str(params.get("operation", "call")).strip().lower()
        if operation not in PARAMS.mode_names:
            raise ValueError(
                f"Unknown MCP operation: {operation!r}. "
                "Supported: call, list_tools."
            )

        tool_name = params.get("tool")
        if operation == "call":
            if not isinstance(tool_name, str) or not tool_name.strip():
                raise ValueError(
                    "McpPlugin requires params['tool'] as a non-empty string "
                    "(or set operation: list_tools to discover tools)."
                )
            tool_name = tool_name.strip()

        arguments = params.get("arguments") or {}
        if not isinstance(arguments, dict):
            raise ValueError("McpPlugin params['arguments'] must be an object.")

        parse = str(params.get("parse", "auto")).strip().lower()
        if parse not in PARSE_MODES:
            raise ValueError(
                f"Unknown parse mode: {parse!r}. Supported: auto, json, text."
            )
        fail_on_error = _as_bool(params.get("fail_on_error"), default=True)

        async def _go() -> dict[str, Any]:
            async with self._open_session(cfg) as session:
                if operation == "list_tools":
                    return {"kind": "list", "tools": await _list_all_tools(session)}
                called = await session.call_tool(tool_name, arguments)
                return {"kind": "call", "result": called}

        async def _go_timed() -> dict[str, Any]:
            return await asyncio.wait_for(_go(), timeout=float(timeout_seconds))

        try:
            outcome = _run_coroutine(_go_timed())
        except asyncio.TimeoutError as exc:
            raise RuntimeError(
                f"MCP {operation} on server {server_name!r} timed out "
                f"after {timeout_seconds}s."
            ) from exc
        except Exception as exc:
            # The MCP SDK's own transport exception text (an http/sse
            # connection failure, say) may echo the server's configured
            # URL back, userinfo included (issue #819).
            why = http_conventions.scrub_embedded_urls(str(exc))
            if self.limited and isinstance(exc, OSError) and exc.filename is not None:
                # What it names is the command, or the folder to start it in.
                logger.info("In full, which the document isn't told: %s", why)
                why = "its command can't be started"
            raise RuntimeError(
                f"MCP {operation} on server {server_name!r} failed: {why}"
            ) from exc

        if outcome["kind"] == "list":
            if outcome["tools"] is None:
                raise RuntimeError(
                    f"MCP list_tools on server {server_name!r} failed: its list of "
                    f"tools did not end after {_MAX_TOOL_PAGES} pages."
                )
            tools_payload = [_describe_tool(t) for t in outcome["tools"]]
            return ToolResult(
                value=tools_payload,
                raw={
                    "server": server_name,
                    "tool": None,
                    "transport": transport,
                    "operation": "list_tools",
                    "is_error": False,
                    "content": None,
                    "structured": None,
                },
                stdout=None,
                stderr=None,
                exit_code=None,
            )

        result: CallToolResult = outcome["result"]
        structured = result.structured_content
        is_error = result.is_error
        texts = [t for t in (_text_of(c) for c in result.content) if t is not None]
        text = held_to_limit("\n".join(texts), f"McpPlugin: the result of {tool_name!r}")

        value: Any
        if parse == "json":
            try:
                value = _json.loads(text) if text else None
            except _json.JSONDecodeError as exc:
                if is_error:
                    # An error's text is conventionally a plain error message,
                    # not JSON — surface it via stderr/exit_code below rather
                    # than crashing the effect.
                    value = None
                else:
                    raise RuntimeError(
                        f"McpPlugin: parse='json' but tool {tool_name!r} returned "
                        f"non-JSON text: {exc}"
                    ) from exc
        elif parse == "text":
            value = text
        else:  # auto
            value = text if structured is None else _without_wrapper(structured)
            if isinstance(value, str):
                try:
                    parsed = _json.loads(value)
                except _json.JSONDecodeError:
                    parsed = None
                if isinstance(parsed, (dict, list)):
                    value = parsed

        return ToolResult(
            value=value,
            raw={
                "server": server_name,
                "tool": tool_name,
                "transport": transport,
                "operation": "call",
                "is_error": is_error,
                "content": [c.model_dump(mode="json") for c in result.content],
                "structured": structured,
            },
            stdout=None,
            stderr=(text or "MCP tool reported an error.") if is_error else None,
            exit_code=None,
            ok=not (fail_on_error and is_error),
        )

    @asynccontextmanager
    async def _open_session(self, cfg: dict[str, Any]) -> AsyncIterator[Any]:
        """Open a transport + initialized ClientSession for a server config.

        Isolated as the single SDK seam so tests can substitute a fake
        session without touching subprocesses or sockets.
        """
        from mcp import ClientSession

        transport = resolve_transport(cfg)
        if transport == "stdio":
            from mcp import StdioServerParameters
            from mcp.client.stdio import get_default_environment, stdio_client

            env_cfg = cfg.get("env") or None
            env: dict[str, str] | None = None
            if env_cfg is not None:
                overrides = {str(k): str(v) for k, v in dict(env_cfg).items()}
                env = {**get_default_environment(), **overrides}
            kwargs: dict[str, Any] = {
                "command": str(cfg["command"]),
                "args": [str(a) for a in (cfg.get("args") or [])],
                "env": env,
            }
            if cfg.get("cwd"):
                kwargs["cwd"] = str(cfg["cwd"])
            server_params = StdioServerParameters(**kwargs)
            async with stdio_client(server_params) as (read, write):
                async with ClientSession(read, write) as session:
                    await session.initialize()
                    yield session
        elif transport == "sse":
            from mcp.client.sse import sse_client

            async with sse_client(
                str(cfg["url"]), headers=cfg.get("headers") or None
            ) as (read, write):
                async with ClientSession(read, write) as session:
                    await session.initialize()
                    yield session
        else:  # http (streamable)
            # mcp 2.0 renamed streamablehttp_client -> streamable_http_client,
            # dropped its `headers=` kwarg in favour of a caller-supplied httpx
            # client, and narrowed the yield from (read, write, get_session_id)
            # to (read, write).
            from mcp.client.streamable_http import (
                create_mcp_http_client,
                streamable_http_client,
            )

            headers_cfg = cfg.get("headers") or None
            headers = (
                {str(k): str(v) for k, v in dict(headers_cfg).items()}
                if headers_cfg is not None
                else None
            )
            async with create_mcp_http_client(headers=headers) as http_client:
                async with streamable_http_client(
                    str(cfg["url"]), http_client=http_client
                ) as (read, write):
                    async with ClientSession(read, write) as session:
                        await session.initialize()
                        yield session

    def check(self) -> CheckResult:
        missing: list[str] = []
        problems: list[str] = []

        if importlib.util.find_spec("mcp") is None:
            missing.append("library:mcp")

        for name in sorted(self.servers):
            server_cfg = self.servers.get(name)
            if not isinstance(server_cfg, dict):
                problems.append(f"server {name!r}: config must be an object")
                continue
            try:
                transport = resolve_transport(server_cfg)
            except ValueError as exc:
                problems.append(f"server {name!r}: {exc}")
                continue
            if transport == "stdio":
                command = str(server_cfg.get("command") or "")
                if command and shutil.which(command) is None:
                    missing.append(f"binary:{command}")

        if missing or problems:
            return CheckResult(
                ok=False,
                missing=sorted(set(missing)),
                message="; ".join(problems) or None,
            )
        if not self.servers:
            return CheckResult(
                ok=True,
                missing=[],
                message=(
                    "no MCP servers configured; declare them under "
                    "runtime.plugins.mcp.servers in config.json."
                ),
            )
        return CheckResult(ok=True, missing=[])
