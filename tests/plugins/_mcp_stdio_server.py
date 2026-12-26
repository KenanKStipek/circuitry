"""MCP servers for test_mcp_client.py, built with the SDK and run over stdio:

    python _mcp_stdio_server.py tools|paged|endless
"""

from __future__ import annotations

import sys
from typing import Any

import anyio
from mcp.server.lowlevel import Server
from mcp.server.mcpserver import Image, MCPServer
from mcp.server.stdio import stdio_server
from mcp.types import ListToolsResult, PaginatedRequestParams, Tool

_PAGE_SIZE = 2


def _serve_tools() -> None:
    server = MCPServer("tools")

    @server.tool()
    def boom() -> str:
        raise ValueError("no")

    @server.tool()
    def greet(who: str) -> str:
        return f"hello {who}"

    @server.tool()
    def structured() -> dict[str, Any]:
        return {"count": 2}

    @server.tool()
    def numbers() -> list[int]:
        return [1, 2]

    @server.tool()
    def count() -> int:
        return 3

    @server.tool()
    def own_result() -> dict[str, Any]:
        return {"result": {"ok": True}}

    @server.tool()
    def json_string() -> str:
        return '{"a": 1}'

    @server.tool(structured_output=False)
    def json_text() -> str:
        return '{"a": 1}'

    @server.tool()
    def image() -> Image:
        return Image(data=b"image", format="png")

    server.run("stdio")


def _serve_pages(*, total: int | None) -> None:
    """*total* tools, or a list that never ends. `MCPServer` sends its tools in
    one page, so this takes the SDK's low-level server."""

    async def list_tools(_ctx: Any, params: PaginatedRequestParams | None) -> ListToolsResult:
        start = int(params.cursor) if params is not None and params.cursor is not None else 0
        end = start + _PAGE_SIZE
        last = total is not None and end >= total
        return ListToolsResult(
            tools=[
                Tool(name=f"tool_{i}", input_schema={"type": "object"})
                for i in range(start, end)
                if total is None or i < total
            ],
            next_cursor=None if last else str(end),
        )

    async def serve() -> None:
        server = Server("paged", on_list_tools=list_tools)
        async with stdio_server() as (read, write):
            await server.run(read, write, server.create_initialization_options())

    anyio.run(serve)


if __name__ == "__main__":
    kind = sys.argv[1]
    if kind == "tools":
        _serve_tools()
    else:
        _serve_pages(total={"paged": 5, "endless": None}[kind])
