"""Each tool against its table, ``PARAMS`` (``circuitry.plugins.tool_params``).

The tools run with what stands around them made up: the programs, the
services, the libraries. For each mode, from the table alone: a step with only
what the mode needs runs; without one of those it is refused before anything
happened; and each parameter that counts in the mode is one that the code asks
for. The other way round, a parameter that a tool asks for and its table
doesn't have fails in each of these runs (:func:`_run`), and in every other test
of this folder (``conftest.py``).
"""

from __future__ import annotations

import ast
import base64
import gzip
import io
import itertools
import json
import os
import random
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import uuid
import zipfile
from collections.abc import AsyncIterator, Callable, Iterator
from contextlib import asynccontextmanager
from dataclasses import dataclass, field, replace
from datetime import datetime
from email.message import Message
from pathlib import Path
from textwrap import indent
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import mcp.types  # noqa: F401 - before the programs are made up
import pytest
import yaml
from noted_params_support import REFUSED, NotedParams
from typer.testing import CliRunner

from circuitry.ask import form
from circuitry.ask.sources import Answer
from circuitry.cli.app import app
from circuitry.core.compiler import compile_orchestration
from circuitry.core.provider_names import TOOLS_OF_A_KIND
from circuitry.core.store.store import Store
from circuitry.core.tool import ToolDefinition, ToolRuntime
from circuitry.core.tool_param_check import ParamProblem, param_problems
from circuitry.generated_doc import generated_document_errors
from circuitry.plugins import cel, embed, rerank
from circuitry.plugins.factory import PLUGIN_REGISTRY, build_plugin
from circuitry.plugins.sql import KINDS as SQL_KINDS
from circuitry.plugins.tool_params import (
    GROUPS,
    KINDS,
    NO_DEFAULT,
    OneOf,
    Param,
    ToolParams,
    params_of,
)
from circuitry.secrets import secret_ref_error

ROOT = Path(__file__).resolve().parents[2]

TOOLS = sorted(PLUGIN_REGISTRY)

TABLES: dict[str, ToolParams] = {tool: params_of(tool) for tool in TOOLS}

#: Where the keys of one entry stand in a step, for each parameter that has
#: entries with keys. An entry is tested like a tool of its own.
ENTRIES: dict[str, Callable[[dict[str, Any]], dict[str, Any]]] = {
    "ask fields": lambda entry: {"fields": {"before": None, "a": entry}},
    "ask options": lambda entry: {"question": "text", "options": [entry]},
}

TABLES |= {
    f"{tool} {param.name}": ToolParams(TABLES[tool].group, "An entry.", "", takes=param.each)
    for tool in TOOLS
    for param in TABLES[tool].params
    if param.each
}

#: Each tool with each of its modes, or with none.
TOOLS_AND_MODES = [
    (tool, mode) for tool, table in TABLES.items() for mode in (table.mode_names or (None,))
]

#: The libraries that the tools import, all of them made up here.
LIBRARIES = (
    "atlassian",
    "boto3",
    "botocore",
    "botocore.config",
    "chromadb",
    "discord",
    "dns",
    "dns.resolver",
    "feedparser",
    "github",
    "google",
    "google.oauth2",
    "googleapiclient",
    "googleapiclient.discovery",
    "googleapiclient.http",
    "notion_client",
    "pdfplumber",
    "playwright",
    "playwright.sync_api",
    "psutil",
    "psycopg",
    "psycopg.rows",
    "psycopg.types.json",
    "requests",
    "requests.exceptions",
    "sentence_transformers",
    "slack_sdk",
    "surrealdb",
    "surrealdb.errors",
    "trafilatura",
    "whois",
    "wikipediaapi",
    # The drivers of `sql`, with the packages that they are in.
    *dict.fromkeys(
        ".".join(kind.module.split(".")[:end])
        for kind in SQL_KINDS.values()
        for end in range(1, kind.module.count(".") + 2)
        if kind.module and kind.module != "psycopg"
    ),
)

#: What makes a client, or says who one is: it reaches nothing.
CLIENTS = {
    "Auth.Token",
    "Client",
    "Config",
    "service_account.Credentials.from_service_account_file",
    "Github",
    "Jira",
    "WebClient",
    "build",
    "client",
}

KEYS = {
    "ANTHROPIC_API_KEY": "key",
    "BRAVE_API_KEY": "key",
    "EXA_API_KEY": "key",
    "TAVILY_API_KEY": "key",
    "GITHUB_TOKEN": "key",
    "GOOGLE_APPLICATION_CREDENTIALS": "key.json",
    "JIRA_TOKEN": "key",
    "JIRA_URL": "https://example.com",
    "JIRA_USER": "ada",
    "LINEAR_API_KEY": "key",
    "NOTION_TOKEN": "key",
    "SLACK_BOT_TOKEN": "key",
    "SEARXNG_URL": "https://search.example.com",
    "SURREAL_TOKEN": "key",
    "DATABASE_URL": "postgresql://ada@example.com/shop",
    "MYSQL_URL": "mysql://ada@127.0.0.1/shop",
    "MSSQL_URL": "mssql://ada@127.0.0.1/shop",
    "CLICKHOUSE_URL": "http://ada@127.0.0.1/shop",
    "SHOP_DB": "postgresql://ada@example.com/other",
}

#: Stands for the folder that the test runs in, as an absolute path.
FOLDER = "<folder>"

#: What a field of `ask` can have.
FIELD = {"options": ["a", "b"], "when": "before == 'text'", "min": 1, "max": 2}

#: A value for a parameter, where the one of its kind (:func:`_value`) isn't
#: one that the tool can work with; ``"<tool> <mode>"`` goes before the tool.
VALUES: dict[str, dict[str, Any]] = {
    "agent": {"cwd": ".", "tools": ["read"], "env": {"A": "1"}, "result_schema": {"type": "object"}},
    "ask": {"fields": {"a": None}, "title": "a title", "countdown": "20m", **FIELD},
    "ask fields": FIELD,
    "ask options": {"label": "a label"},
    "base64": {"input": "aGk=", "encoding": "ascii"},
    "cel": {"expr": "{'n': 1}", "schema": {"type": "object"}},
    "comfyui": {"model": "a.safetensors", "workflow": {"1": {}}, "reference_image": "a.png", "image_dir": "made"},
    "clock": {"timezone": "Europe/Berlin"},
    "csv": {"input": "a,b\n1,2", "delimiter": ";"},
    "csv write": {"input": [["1", "2"]]},
    "diff_patch": {"patch": "--- a/notes.txt", "target": "."},
    "ffmpeg": {"input": "notes.txt", "vf_drawtext": {"text": "hi"}},
    "fs": {"path": "notes.txt", "encoding": "ascii"},
    "fs list": {"path": "folder"},
    "gcalendar": {"start": "2026-01-01T10:00:00Z", "end": "2026-01-01T11:00:00Z"},
    "gdrive": {"path": "notes.txt"},
    "github": {"repo": "ada/notes"},
    "gpg": {"signature": "notes.txt"},
    "gzip": {"output": "notes.new", "encoding": "ascii"},
    "gzip decompress": {"input": base64.b64encode(gzip.compress(b"hi")).decode()},
    "hash": {"encoding": "ascii"},
    "hex": {"input": "6869", "encoding": "ascii", "separator": ":"},
    "http": {"url": "https://example.com", "save_to": "made.bin", "within": FOLDER, "redirects": "never", "max_bytes": 1000},
    "json": {"input": '{"a": 1}', "path": "a"},
    "linear": {"query": "{ viewer { id } }"},
    "math": {"expression": "1 + 1"},
    "mcp": {"server": "own"},
    "pdf_render": {"base_url": "."},
    "playwright": {"steps": [{"action": "click", "selector": "a"}]},
    "port_check": {"port": 1},
    "postgres": {"sql": "select 1", "statements": [{"sql": "select 1"}]},
    "python_eval": {"code": "1 + 1", "inputs": {"n": 1}},
    "sql": {"sql": "select 1", "statements": [{"sql": "select 1"}], "url": {"env": "SHOP_DB"}},
    "regex": {"pattern": "a", "flags": ["ASCII"]},
    "service": {"cwd": ".", "command": ["sleep", "1"], "ports": [1], "ready": 1},
    "shell": {"command": "ls", "allowed_commands": ["ls"]},
    "surrealdb": {"target": "note:1", "record": "note:2", "table": "note"},
    "systemone": {
        "questions": {"good": {"type": "noul", "instructions": "Is it good?"}},
        "state_file": "state.json",
        "within": FOLDER,
    },
    "tar": {"archive": "old.tar", "sources": ["notes.txt"], "destination": "folder"},
    "uuid": {"version": 4, "namespace": "dns"},
    "validate_yaml": {"yaml": "effects: []"},
    "web_search": {"base_url": "https://example.com"},
    "xml": {"input": "<a><b/></a>", "xpath": "//b", "namespaces": {"n": "urn:n"}},
    "zip": {"archive": "old.zip", "sources": ["notes.txt"], "destination": "folder"},
}

SAME_NAME_TWICE = """
effects:
  - {name: a, type: tool, provider: clock}
  - {name: a, type: tool, provider: clock}
"""

#: What else a parameter needs beside it to work, or to make a difference.
BESIDE: dict[tuple[str, str], dict[str, Any]] = {
    **{
        (tool, name): beside
        for tool in ("ask", "ask fields")
        for name, beside in {
            "max": {"type": "number"},
            "min": {"type": "number"},
            "order": {"options": ["a", "b"]},
        }.items()
    },
    ("base64", "encoding"): {"input": "w6k=", "encoding": "utf-16"},
    ("csv", "from_path"): {"input": "notes.txt"},
    ("diff_patch", "from_label"): {"to": "another text"},
    ("diff_patch", "to_label"): {"to": "another text"},
    ("diff_patch", "from_path"): {"from": "notes.txt"},
    ("diff_patch", "to_path"): {"to": "notes.txt"},
    ("email_smtp", "password"): {"username": "ada"},
    ("email_smtp", "username"): {"password": "secret"},
    ("fs", "create_dirs"): {"path": "a/new/one.txt"},
    ("fs", "recursive"): {"path": "folder"},
    ("gpg", "from_path"): {"input": "notes.txt"},
    ("gzip", "from_path"): {"input": "notes.gz"},
    ("gzip", "output"): {"input": "notes.gz"},
    ("hash", "from_path"): {"input": "notes.txt"},
    ("html_extract", "from_path"): {"input": "page.html", "selector": "p"},
    ("html_extract", "limit"): {"input": "<p>1</p><p>2</p>", "selector": "p"},
    ("http", "overwrite"): {"save_to": "notes.txt"},
    ("json", "indent"): {"input": {"a": 1}},
    ("pdf_render", "from_path"): {"input": "page.html"},
    ("python_eval", "inputs"): {"code": "n"},
    ("regex", "count"): {"input": "a a"},
    ("rerank", "top_k"): {"candidates": ["a", "b"]},
    ("s3", "path"): {"path": "notes.txt"},
    ("service", "shell"): {"command": "sleep 1"},
    ("sql", "params"): {"sql": "select %(a)s"},
    ("validate_yaml", "max_errors"): {"yaml": "effects: [{}, {}]"},
    ("validate_yaml", "strip_fences"): {"yaml": f"```yaml\n{SAME_NAME_TWICE}\n```"},
    ("xml", "from_path"): {"input": "page.html"},
    ("xml", "namespaces"): {"xpath": "//n:b"},
}

#: What ``runtime.plugins.<tool>`` has to say for the tool to run at all.
CONFIG: dict[str, dict[str, Any]] = {
    "comfyui": {"base_url": "http://127.0.0.1:1", "default_model": "a.safetensors"},
    "mcp": {"servers": {"own": {"command": "own"}}},
    "surrealdb": {"url": "ws://127.0.0.1:1", "namespace": "a", "database": "b"},
    "systemone": {"base_url": "http://127.0.0.1:1"},
}


#: Read before the tool looks at its mode, and then not used in every one.
READ_IN_EVERY_MODE: dict[str, set[str]] = {
    "fs": {"encoding"},
    "gpg": {"armor", "output"},
    "html_extract": {"attribute"},
    "mcp": {"arguments", "fail_on_error", "parse", "tool"},
}


class Reached(BaseException):
    """The tool is about to start something that a test can't stand in for."""


@dataclass
class Outside:
    """What the tools reach, and whether one did."""

    folder: Path
    #: Where the tools make their temporary files.
    temp: Path
    touched: list[str] = field(default_factory=list)
    #: What it was given there.
    given: list[Any] = field(default_factory=list)
    #: The program ends with an error, the server answers with one.
    fails: bool = False
    libraries: dict[str, MagicMock] = field(default_factory=dict)

    def touch(self, what: str, *given: Any) -> None:
        self.touched.append(what)
        self.given.append((what, *given))

    def library(self, name: str) -> MagicMock:
        """A library that notes each call of it."""
        return self.libraries.setdefault(name, MagicMock(name=name))

    def files(self) -> dict[str, bytes | None]:
        return {
            str(path.relative_to(self.folder)): path.read_bytes() if path.is_file() else None
            for path in self.folder.rglob("*")
        }

    def start_over(self) -> None:
        """Forgets what was called, not what the libraries answer."""
        self.touched.clear()
        self.given.clear()
        for library in self.libraries.values():
            library.reset_mock()
        self.libraries["psycopg"].connect.return_value.read_only = None
        self.libraries["psycopg"].connect.return_value.info.encoding = "utf-8"
        self.libraries["dns.resolver"].Resolver.return_value.nameservers = None

    def put_back(self, files: dict[str, bytes | None]) -> None:
        for name in sorted(self.files().keys() - files.keys(), reverse=True):
            path = self.folder / name
            path.rmdir() if path.is_dir() else path.unlink()
        for name, content in files.items():
            path = self.folder / name
            if content is None:
                path.mkdir(exist_ok=True)
            elif not path.exists() or path.read_bytes() != content:
                path.write_bytes(content)

    def was_reached(self) -> list[str]:
        return self.touched + [
            f"{name}.{call[0]}"
            for name, library in self.libraries.items()
            for call in library.mock_calls
            if call[0] not in CLIENTS
        ]


class OneMoment(datetime):
    @classmethod
    def now(cls, tz: Any = None) -> OneMoment:
        return cls(2026, 1, 2, 3, 4, 5, tzinfo=tz)


@pytest.fixture
def outside(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Outside:
    folder = tmp_path / "folder of the run"
    folder.mkdir()
    world = Outside(folder, tmp_path / "temp")
    for name in LIBRARIES:
        monkeypatch.setitem(sys.modules, name, world.library(name))
        package, _, module = name.rpartition(".")
        if package in world.libraries:
            setattr(world.libraries[package], module, world.library(name))
    requests: Any = sys.modules["requests"]
    for failure in ("RequestException", "HTTPError", "Timeout", "ConnectionError"):
        for module in (requests, requests.exceptions, sys.modules["requests.exceptions"]):
            setattr(module, failure, type(failure, (Exception,), {}))
    answer = MagicMock(status_code=200, text="{}", headers={}, content=b"{}")
    answer.json.return_value = {"data": {}}

    class Session:
        def __enter__(self) -> Session:
            return self

        def __exit__(self, *_: Any) -> None:
            pass

        def request(self, *args: Any, **options: Any) -> Any:
            world.touch("a request", args, options)
            answer.status_code = 500 if world.fails else 200
            return answer

        get = post = request

    requests.Session = Session
    requests.post = Session().post
    feed: Any = sys.modules["feedparser"]
    feed.parse.return_value.entries = [{"title": "a"}, {"title": "b"}]
    browser: Any = sys.modules["playwright.sync_api"]
    browser.TimeoutError = browser.Error = type("Error", (Exception,), {})
    opened = browser.sync_playwright.return_value.__enter__.return_value
    for name in ("chromium", "firefox", "webkit"):
        page = getattr(opened, name).launch().new_context().new_page()
        page.url = "https://example.com"
        page.inner_text.return_value = page.content.return_value = "hi"
    sys.modules["surrealdb.errors"].TransportTimeoutError = type("E", (Exception,), {})  # type: ignore[attr-defined]
    surreal: Any = sys.modules["surrealdb"]
    for database in (surreal.Surreal.return_value, surreal.Surreal.return_value.__enter__.return_value):
        database.query_raw.return_value = {"result": []}
    mysql: Any = sys.modules["mysql.connector"]
    cursor = mysql.connect.return_value.cursor.return_value
    cursor.fetchall.return_value, cursor.description = [["8.4", "ANSI"]], None
    drive: Any = sys.modules["googleapiclient.http"]
    drive.MediaIoBaseDownload.return_value.next_chunk.return_value = (None, True)
    bucket: Any = sys.modules["boto3"]
    bucket.client.return_value.get_object.return_value = {"Body": io.BytesIO(b"hi")}
    for name, value in KEYS.items():
        monkeypatch.setenv(name, value)
    monkeypatch.chdir(folder)
    monkeypatch.setattr(tempfile, "tempdir", str(world.temp))
    # What is another one each time, so that two runs can be compared.
    monkeypatch.setattr(time, "sleep", lambda _: None)
    monkeypatch.setattr(time, "time", lambda: 1_800_000_000.0)
    monkeypatch.setattr(uuid, "uuid1", lambda: uuid.UUID(int=1, version=1))
    monkeypatch.setattr(uuid, "uuid4", lambda: uuid.UUID(int=4, version=4))
    if hasattr(os, "getloadavg"):
        # The load of this computer changes between two runs that are compared.
        monkeypatch.setattr(os, "getloadavg", lambda: (1.5, 1.0, 0.5))
    for module in ("ask", "clock", "comfyui"):
        monkeypatch.setattr(f"circuitry.plugins.{module}.datetime", OneMoment)
    monkeypatch.setattr(
        sys.modules["psutil"],
        "process_iter",
        lambda *_, **__: [
            SimpleNamespace(info={"pid": pid, "name": name, "cpu_percent": 1.0, "memory_percent": 1.0})
            for pid, name in ((1, "b"), (2, "a"))
        ],
    )
    Path("notes.txt").write_text("a,b\n1,2\n", encoding="utf-8")
    Path("page.html").write_text("<p>hi</p>", encoding="utf-8")
    Path("state.json").write_text("{}", encoding="utf-8")
    Path("a.png").write_bytes(b"picture")
    Path("notes.gz").write_bytes(gzip.compress(b"hi"))
    Path("folder").mkdir()
    with tarfile.open("old.tar", "w") as tar:
        tar.add("notes.txt")
    with zipfile.ZipFile("old.zip", "w") as archive:
        archive.write("notes.txt")

    def program(command: list[str], **options: Any) -> subprocess.CompletedProcess[str]:
        files = [path.read_bytes() for path in world.temp.rglob("*") if path.is_file()]
        world.touch(command[0], command, options, files)
        return subprocess.CompletedProcess(command, int(world.fails), stdout="{}", stderr="")

    for module in ("_subprocess", "diff_patch", "ffmpeg", "gpg", "pdf_render"):
        monkeypatch.setattr(f"circuitry.plugins.{module}.run_tracked", program)
    monkeypatch.setattr("circuitry.plugins._subprocess.shutil.which", lambda name: f"/bin/{name}")

    def curl(*, url: str, text: bool = True, **options: Any) -> subprocess.CompletedProcess[Any]:
        world.touch(url, options)
        picture = {"images": [{"filename": "a.png", "subfolder": "", "type": "output"}]}
        reply: Any = {
            "results": [],
            "web": {"results": []},
            "prompt_id": "1",
            "name": "a.png",
            "1": {"outputs": {"9": picture}, "status": {"completed": True}},
        }
        body = json.dumps(reply)
        return subprocess.CompletedProcess(["curl"], 0, body if text else body.encode(), "")

    for module in ("comfyui", "weather", "web_search"):
        monkeypatch.setattr(f"circuitry.plugins.{module}.run_curl", curl)

    def open_address(_: Any, request: Any, *__: Any, **options: Any) -> Any:
        world.touch(request.full_url, request.get_method(), request.data, request.headers, options)
        reply = MagicMock(status=200, headers={"Content-Type": "application/json"})
        reply.read.side_effect = [b'{"answers": {"good": {"probabilities": {"true": 1.0}}}}', b""]
        reply.__enter__.return_value = reply
        if world.fails:
            raise urllib.error.HTTPError(request.full_url, 500, "no", Message(), io.BytesIO(b"no"))
        return reply

    monkeypatch.setattr("urllib.request.OpenerDirector.open", open_address)

    def start(*args: Any, **options: Any) -> Any:
        world.touch("a program of its own", args, options)
        raise Reached

    monkeypatch.setattr("circuitry.plugins.service.subprocess.Popen", start)
    monkeypatch.setattr("circuitry.plugins.agent.run_agent_session", start)

    @asynccontextmanager
    async def session(*_: Any) -> AsyncIterator[Any]:
        result = SimpleNamespace(structured_content=None, is_error=world.fails, content=[])
        listed = SimpleNamespace(tools=[], next_cursor=None)

        async def call_tool(*args: Any) -> Any:
            world.touch("an MCP server", args)
            return result

        yield SimpleNamespace(call_tool=call_tool, list_tools=AsyncMock(return_value=listed))

    monkeypatch.setattr("circuitry.plugins.mcp_client.McpPlugin._open_session", session)
    monkeypatch.setattr("circuitry.plugins.email_smtp.smtplib", world.library("smtplib"))
    monkeypatch.setattr("circuitry.plugins.port_check.socket", world.library("socket"))

    def read_form(*args: Any, **options: Any) -> form.Reading:
        reading = form.read_form(*args, **options)
        world.given.append(reading)
        return reading

    monkeypatch.setattr("circuitry.ask.step.read_form", read_form)
    return world


def _answer_to(asked: form.Reading) -> Answer:
    """What a person could answer to *asked*."""
    assert asked.form is not None
    answers = {}
    for entry in asked.form.data["fields"]:
        by_type = {"string": "text", "integer": 1, "number": 1.5, "boolean": True, "array": ["text"]}
        by_format = {
            "date": "2026-01-02",
            "time": "03:04",
            "date-time": "2026-01-02T03:04",
            "file": "notes.txt",
            "folder": "folder",
        }
        answer: Any = by_format.get(entry.get("format", ""), by_type[entry["type"]])
        if "options" in entry:
            values = [option["value"] for option in reversed(entry["options"])]
            answer = values if entry["type"] == "array" else values[0]
        answers[entry["name"]] = answer
    return Answer("answers", answers["value"] if asked.form.data["single"] else answers)


def _value(tool: str, mode: str | None, param: Param) -> Any:
    """Something that *param* can be."""
    for values in (VALUES.get(f"{tool} {mode}", {}), VALUES.get(tool, {})):
        if param.name in values:
            return values[param.name]
    if param.values:
        return [param.values[0]] if param.kind.startswith("list") else param.values[0]
    if param.name == "cwd":
        return FOLDER
    return {
        "text": "text",
        "int": 1,
        "number": 1.5,
        "bool": True,
        "ms": 100,
        "mapping": {"a": "1"},
        "list": [["a"]],
        "list[text]": ["text"],
        "list[int]": [1],
        "list[number]": [1.5],
        "list[mapping]": [{"a": "1"}],
        "any": "text",
    }[param.kinds[0]]


def _is_needed(table: ToolParams, param: Param, mode: str | None) -> bool:
    """Whether a step in *mode* with nothing else needs *param*."""
    when = param.needed_with
    by_default = when is not None and table.param(when.param).default in when.values
    return param.needed_in(mode) or by_default


def _needed(tool: str, mode: str | None) -> dict[str, Any]:
    """A step with nothing but what *tool* needs in *mode*."""
    table = TABLES[tool]
    params = {table.mode_param: mode} if mode is not None else {}
    params |= {p.name: _value(tool, mode, p) for p in table.takes if _is_needed(table, p, mode)}
    for group in table.one_of:
        if group.needed and group.counts_in(mode) and not set(group.names) & set(params):
            params[group.names[0]] = _value(tool, mode, table.param(group.names[0]))
    return params


def _with(tool: str, mode: str | None, param: Param) -> dict[str, Any]:
    """The same with *param* too, and with what it only counts with."""
    table = TABLES[tool]
    params = _needed(tool, mode)
    for group in table.one_of:
        if param.name in group.names and group.counts_in(mode):
            for other in group.names:
                params.pop(other, None)
    params[param.name] = _value(tool, mode, param)
    for other in table.takes:
        when = other.needed_with
        if when and when.param in params and (not when.values or params[when.param] in when.values):
            params.setdefault(other.name, _value(tool, mode, other))
    if param.only_with is not None:
        when = param.only_with
        for group in table.one_of:
            if when.param in group.names:
                for other_name in group.names:
                    params.pop(other_name, None)
        params[when.param] = when.values[0] if when.values else _value(tool, mode, table.param(when.param))
        for other in table.takes:
            needed = other.needed_with
            if needed is None or needed.param != when.param:
                continue
            if not needed.values or params[when.param] in needed.values:
                params.setdefault(other.name, _value(tool, mode, other))
    return params | BESIDE.get((tool, param.name), {})


@dataclass(frozen=True)
class Outcome:
    #: ``None`` when the tool did its work.
    error: BaseException | None
    #: What it reached outside, and the files that aren't as they were.
    did: list[str]
    read: set[str]
    #: All that can be seen of it, to compare two.
    seen: str


def _run(tool: str, params: dict[str, Any], outside: Outside) -> Outcome:
    in_table = {param.name for param in TABLES[tool].params}
    tool, _, entry = tool.partition(" ")
    plugin: Any = build_plugin(plugin_name=tool, runtime={"plugins": {tool: CONFIG.get(tool, {})}})
    read: set[str] = set()
    params = {
        name: str(outside.folder) if value == FOLDER else value for name, value in params.items()
    }
    before = outside.files()
    error: BaseException | None = None
    result: Any = None
    outside.start_over()
    random.seed(1)
    shutil.rmtree(outside.temp, ignore_errors=True)
    outside.temp.mkdir()
    tempfile._name_sequence = map(str, itertools.count())  # type: ignore[attr-defined]
    for models in (embed._MODEL_CACHE, rerank._MODEL_CACHE):
        models.clear()
    noted: dict[str, Any] = NotedParams(params, read)
    if entry:
        noted = ENTRIES[f"{tool} {entry}"](noted)
    try:
        if tool == "ask":
            result = plugin.answer(
                params=noted,
                step="a",
                by_model=False,
                take=lambda _question: _answer_to(outside.given[-1]),
                on_open=lambda _record: None,
            )
        elif tool == "cel":
            # What `cof check` refuses never gets to the tool.
            if problems := cel.static_param_errors(params, has_params_json=False):
                raise ValueError("; ".join(problems))
            result = plugin.evaluate(params=noted, ctx={"state": {}})
        else:
            result = plugin.execute(params=noted, timeout_seconds=5)
    except (Exception, Reached) as exc:
        error = exc
    beyond = read - in_table - REFUSED.get(tool, set())
    assert not beyond, f"read by the tool, and not in its PARAMS: {beyond}"
    after = outside.files()
    changed = [name for name in before.keys() | after.keys() if before.get(name, 0) != after.get(name, 0)]
    calls = [library.mock_calls for library in outside.libraries.values()]
    calls.append(outside.libraries["psycopg"].connect.return_value.read_only)
    calls.append(outside.libraries["dns.resolver"].Resolver.return_value.nameservers)
    written = [(name, after.get(name)) for name in sorted(changed)]
    seen = re.sub(r"id='\d+'|0x[0-9a-f]+", "", repr((result, error, outside.given, calls, written)))
    return Outcome(error, outside.was_reached() + sorted(changed), read, seen)


def test_a_run_finds_a_parameter_that_the_table_lacks(
    outside: Outside, monkeypatch: pytest.MonkeyPatch
) -> None:
    table = TABLES["clock"]
    monkeypatch.setitem(
        TABLES, "clock", replace(table, takes=tuple(p for p in table.takes if p.name != "timezone"))
    )
    with pytest.raises(AssertionError, match=r"not in its PARAMS: \{'timezone'\}"):
        _run("clock", {}, outside)


def _said(tool: str, params: dict[str, Any]) -> list[ParamProblem]:
    """What a check says of a step with these *params*, which are all known."""
    known = {name: "/a" if value == FOLDER else value for name, value in params.items()}
    return param_problems(tool, known, is_open=lambda _: False)


#: `ask` and `cel` look at their parameters themselves when a document is checked.
CHECKED_BY_THE_TABLE = [
    (tool, mode) for tool, mode in TOOLS_AND_MODES if tool.split()[0] not in ("ask", "cel")
]


@pytest.mark.parametrize(("tool", "mode"), CHECKED_BY_THE_TABLE)
def test_the_check_says_what_the_tool_does_with_a_name_it_doesnt_know(
    tool: str, mode: str | None, outside: Outside
) -> None:
    needed = _needed(tool, mode)
    assert _said(tool, needed) == []
    [problem] = _said(tool, needed | {"no_such_name": 1})
    assert (problem.key, problem.code, problem.is_error) == ("no_such_name", "unknown-key", False)
    assert _did_its_work(_run(tool, needed | {"no_such_name": 1}, outside))
    for param in TABLES[tool].takes:
        if not param.counts_in(mode):
            [problem] = _said(tool, needed | {param.name: _value(tool, param.modes[0], param)})
            assert (problem.key, problem.code, problem.is_error) == (param.name, "no-effect", False)


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in CHECKED_BY_THE_TABLE
        for param in TABLES[tool].takes
        if param.only_with is not None and param.counts_in(mode)
    ],
)
def test_the_check_says_what_the_tool_does_with_one_that_goes_with_another(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    param = TABLES[tool].param(name)
    when = param.only_with
    assert when is not None
    other = TABLES[tool].param(when.param)
    others: list[Any] = [None]
    if when.values:
        others += [not when.values[0]] if other.kind == "bool" else sorted({*other.values} - {*when.values})
    for value in others:
        without = _needed(tool, mode) | {when.param: value}
        for more in TABLES[tool].takes:
            if more.needed_with is not None and value in more.needed_with.values:
                without[more.name] = _value(tool, mode, more)
        given = without | {name: _value(tool, mode, param)}
        if value is None:
            del given[when.param], without[when.param]
        problems = [problem for problem in _said(tool, given) if problem.key == name]
        if value is None and when.values and other.default in (NO_DEFAULT, *when.values):
            assert not problems  # The settings, or the default, say which one it is.
            continue
        [problem] = problems
        files = outside.files()
        outcome = _run(tool, given, outside)
        outside.put_back(files)
        if problem.is_error:
            assert _refused(outcome), value
        else:
            assert outcome.seen == _run(tool, without, outside).seen, value


#: What the tool refuses for some value that isn't a text, and the check says
#: nothing about: it depends on the mode, on what is inside, or on a number
#: being one that the tool can use. This may only get shorter.
NOT_SAID = {
    ("agent", "prompt"),
    ("csv", "input"),
    ("gpg", "input"),
    ("http", "body"),
    ("http", "headers"),
    ("http", "max_bytes"),
    ("playwright", "steps"),
    ("postgres", "statements"),
    ("python_eval", "inputs"),
    ("s3", "content"),
    ("s3", "path"),
    ("service", "command"),
    ("service", "grace_ms"),
    ("service", "ready"),
    ("service", "ready_timeout_ms"),
    ("shell", "allowed_commands"),
    ("sql", "params"),
    ("sql", "statements"),
    ("sql", "url"),
    ("systemone", "questions"),
    ("tar", "sources"),
    ("web_search", "max_results"),
    ("webhook", "headers"),
    ("xml", "namespaces"),
    ("zip", "sources"),
}

ANOTHER_KIND = {
    "text": "zz", "number": 3, "true": True, "list": ["zz"], "numbers": [3],
    "mappings": [{"zz": "1"}], "mapping": {"zz": "1"},
}  # fmt: skip


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in CHECKED_BY_THE_TABLE
        for param in TABLES[tool].params
        if param.counts_in(mode) and param.kind != "any"
    ],
)
def test_the_check_says_what_the_tool_does_with_a_value_of_another_kind(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    param = TABLES[tool].param(name)
    base = _needed(tool, mode) if name == TABLES[tool].mode_param else _with(tool, mode, param)
    files = outside.files()

    def run(params: dict[str, Any]) -> Outcome:
        outcome = _run(tool, params, outside)
        outside.put_back(files)
        return outcome

    for what, value in ANOTHER_KIND.items():
        given = base | {name: value}
        problems = [problem for problem in _said(tool, given) if problem.key == name]
        outcome = run(given)
        if not problems:
            # A text can be wrong in many ways that only the tool knows of.
            assert what == "text" or _did_its_work(outcome) or (tool, name) in NOT_SAID, what
            continue
        if problems[0].is_strict:
            continue  # It never gets to the tool: the next test.
        if problems[0].is_error:
            assert not _did_its_work(outcome), what
        elif problems[0].code == "wrong-type":
            left_out = {key: value for key, value in base.items() if key != name}
            assert outcome.seen == run(left_out).seen, what


#: What isn't a text, not even where it is empty, `false` or 0.
NO_TEXT: tuple[tuple[str, Any], ...] = (
    ("list", ["zz"]), ("list", []), ("mapping", {"zz": "1"}), ("mapping", {}),
    ("mapping", {"secret": "zz"}), ("number", 3), ("number", 0), ("bool", True), ("bool", False),
)  # fmt: skip


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in CHECKED_BY_THE_TABLE
        for param in TABLES[tool].params
        if param.counts_in(mode) and param.strict
    ],
)
def test_a_value_of_another_kind_from_the_run_never_gets_to_the_tool(
    tool: str, mode: str | None, name: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    param = TABLES[tool].param(name)

    def build(**_: Any) -> Any:
        raise AssertionError("the tool was built")

    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", build)
    params = _with(tool, mode, param) | {name: {"from": "input.given"}}
    is_text = param.kind == "text"
    values = [value for kind, value in NO_TEXT if kind not in param.also_takes]
    refused = 0
    for value in values if is_text else (["zz"], {"zz": "1"}, "zz", 3):
        if not any(problem.key == name for problem in _said(tool, params | {name: value})):
            continue
        step = ToolDefinition(name="step", provider=tool, params=params)
        store = Store(state={"input": {"given": value}})
        with pytest.raises(ValueError, match=f"^Tool effect 'step': '{name}' of the tool '{tool}' has to be "):
            ToolRuntime(step).execute(store=store, ctx=store.state)
        refused += 1
    assert refused == len(values) if is_text else refused


@pytest.mark.parametrize(("tool", "mode"), TOOLS_AND_MODES)
def test_a_step_with_what_is_needed_runs(tool: str, mode: str | None, outside: Outside) -> None:
    outcome = _run(tool, _needed(tool, mode), outside)
    assert outcome.error is None or isinstance(outcome.error, Reached), repr(outcome.error)


def _needed_ones(tool: str, mode: str | None) -> list[tuple[str, ...]]:
    table = TABLES[tool]
    single = [(p.name,) for p in table.params if _is_needed(table, p, mode)]
    groups = [group.names for group in table.one_of if group.needed and group.counts_in(mode)]
    return single + groups


@pytest.mark.parametrize(
    ("tool", "mode", "names"),
    [(tool, mode, names) for tool, mode in TOOLS_AND_MODES for names in _needed_ones(tool, mode)],
)
def test_without_one_that_is_needed_nothing_happens(
    tool: str, mode: str | None, names: tuple[str, ...], outside: Outside
) -> None:
    params = {name: value for name, value in _needed(tool, mode).items() if name not in names}
    outcome = _run(tool, params, outside)
    assert outcome.error is not None, "it isn't needed: the step ran without it"
    assert not isinstance(outcome.error, Reached)
    assert not outcome.did, f"refused only after {outcome.did}: {outcome.error!r}"
    if (tool, mode) in CHECKED_BY_THE_TABLE:
        [problem] = _said(tool, params)
        assert (problem.is_error, problem.code) == (True, "missing-key")


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in TOOLS_AND_MODES
        for param in TABLES[tool].params
        if param.counts_in(mode)
    ],
)
def test_the_code_asks_for_each_parameter(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    param = TABLES[tool].param(name)
    params = _needed(tool, mode) if name == TABLES[tool].mode_param else _with(tool, mode, param)
    outcome = _run(tool, params, outside)
    assert outcome.error is None or isinstance(outcome.error, Reached), repr(outcome.error)
    assert name in outcome.read


@pytest.mark.parametrize(
    ("tool", "mode"), [(tool, mode) for tool, mode in TOOLS_AND_MODES if mode is not None]
)
def test_a_parameter_of_another_mode_isnt_asked_for(
    tool: str, mode: str, outside: Outside
) -> None:
    others = {p.name for p in TABLES[tool].params if not p.counts_in(mode)}
    outcome = _run(tool, _needed(tool, mode), outside)
    assert not (outcome.read & others) - READ_IN_EVERY_MODE.get(tool, set())


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in TOOLS_AND_MODES
        for param in TABLES[tool].params
        if param.counts_in(mode) and param.default is not NO_DEFAULT
    ],
)
def test_a_default_does_what_leaving_it_out_does(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    table = TABLES[tool]
    param = table.param(name)
    if name == table.mode_param:
        mode = table.default_mode
    default = list(param.default) if isinstance(param.default, tuple) else param.default
    given = _with(tool, mode, param) | {name: default}
    left_out = {key: value for key, value in given.items() if key != name}
    files = outside.files()
    with_it = _run(tool, given, outside)
    outside.put_back(files)
    without = _run(tool, left_out, outside)
    assert without.seen == with_it.seen


#: What only shows in the work of a program or a service that these tests don't
#: have; the tool's own tests have it. This may only get shorter.
NOT_SEEN_HERE = {
    ("http", "redirects"),
    ("service", "grace_ms"),
    ("service", "ready_timeout_ms"),
}

#: A step in which the parameter makes a difference, where it doesn't in the
#: one with what is needed.
IN_WHICH_IT_SHOWS: dict[tuple[str, str], dict[str, Any]] = {
    ("cel", "strict"): {"expr": "state.nothing"},
    ("http", "within"): {"save_to": "../made.bin"},
    ("validate_yaml", "compile"): {"yaml": SAME_NAME_TWICE},
}

#: Another value than the default, where the one from ``VALUES`` is the same.
OTHERS: dict[tuple[str, str], Any] = {
    ("agent", "engine"): "claude_code",
    ("ask", "type"): "integer",
    ("ask fields", "type"): "integer",
    ("cel", "schema"): {"type": "string"},
    ("comfyui", "image_output"): "base64",
    ("comfyui", "model"): "b.safetensors",
    ("http", "max_bytes"): 1,
    ("http", "parse"): "text",
    ("service", "cwd"): "folder",
    ("shell", "allowed_commands"): ["cat"],
    ("uuid", "count"): 2,
    ("validate_yaml", "max_errors"): 1,
    ("web_search", "engine"): "tavily",
}


def _another(tool: str, mode: str | None, param: Param) -> Any:
    """A value for *param* that isn't its default."""
    if (tool, param.name) in OTHERS:
        return OTHERS[tool, param.name]
    if param.name == "encoding":
        return "utf-16"
    if param.default is True:
        return False
    others = [value for value in param.values if value != param.default]
    if others and not param.kind.startswith("list"):
        return others[0]
    return _value(tool, mode, param)


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in TOOLS_AND_MODES
        for param in TABLES[tool].takes
        if param.counts_in(mode) and not _is_needed(TABLES[tool], param, mode)
        if (tool, param.name) not in NOT_SEEN_HERE
    ],
)
def test_a_parameter_changes_what_the_tool_does(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    param = TABLES[tool].param(name)
    given = _with(tool, mode, param) | IN_WHICH_IT_SHOWS.get((tool, name), {})
    given[name] = _another(tool, mode, param)
    left_out = {key: value for key, value in given.items() if key != name}
    outside.fails = name in ("allow_nonzero", "fail_on_error", "retries")
    files = outside.files()
    with_it = _run(tool, given, outside)
    outside.put_back(files)
    without = _run(tool, left_out, outside)
    assert without.seen != with_it.seen


def _did_its_work(outcome: Outcome) -> bool:
    return outcome.error is None or isinstance(outcome.error, Reached)


def _refused(outcome: Outcome) -> bool:
    """The tool said no before it did anything."""
    return not _did_its_work(outcome) and not outcome.did


@pytest.mark.parametrize(("tool", "mode"), [(t, m) for t, m in TOOLS_AND_MODES if m is not None])
def test_a_mode_can_be_written_in_capitals(tool: str, mode: str, outside: Outside) -> None:
    params = _needed(tool, mode) | {TABLES[tool].mode_param: mode.upper()}
    assert _did_its_work(_run(tool, params, outside))


@pytest.mark.parametrize("tool", [tool for tool, table in TABLES.items() if table.modes])
def test_a_mode_that_isnt_there_is_refused(tool: str, outside: Outside) -> None:
    table = TABLES[tool]
    params = _needed(tool, table.mode_names[0]) | {table.mode_param: "no-such-mode"}
    outcome = _run(tool, params, outside)
    assert _refused(outcome), (outcome.error, outcome.did)
    assert [(p.key, p.is_error) for p in _said(tool, params)] == [(table.mode_param, True)]


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in TOOLS_AND_MODES
        for param in TABLES[tool].takes
        if param.values and param.counts_in(mode)
    ],
)
def test_the_values_of_the_table_are_the_ones_the_tool_takes(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    param = TABLES[tool].param(name)

    def run(value: Any) -> Outcome:
        params = _with(tool, mode, param) | {name: value}
        for other in TABLES[tool].takes:
            for when in (other.only_with, other.needed_with):
                known = value.lower() if param.any_case and isinstance(value, str) else value
                if when is not None and when.param == name and known in when.values:
                    params |= {other.name: _value(tool, mode, other)} | BESIDE.get((tool, other.name), {})
        if param.kind.startswith("list"):
            params[name] = [value]
        files = outside.files()
        outcome = _run(tool, params, outside)
        outside.put_back(files)
        if any(problem.code == "conflicting-keys" for problem in _said(tool, params)):
            # What the table says that this one can't do.
            assert _refused(outcome)
            return replace(outcome, error=None)
        return outcome

    for value in param.values:
        written = value.upper() if param.any_case else value
        assert _did_its_work(run(written)), written
    no_such = "no-such-value" if isinstance(value, str) else 99
    assert _refused(run(no_such))
    if (tool, mode) in CHECKED_BY_THE_TABLE:
        params = _with(tool, mode, param)
        params |= {name: [no_such] if param.kind.startswith("list") else no_such}
        [problem] = [problem for problem in _said(tool, params) if problem.key == name]
        assert problem.is_error


@pytest.mark.parametrize(
    ("tool", "mode", "name"),
    [
        (tool, mode, param.name)
        for tool, mode in TOOLS_AND_MODES
        for param in TABLES[tool].takes
        if param.counts_in(mode) and param.kind in ("int", "number", "ms", "bool")
    ],
)
def test_a_number_or_a_yes_or_no_can_be_a_text(
    tool: str, mode: str | None, name: str, outside: Outside
) -> None:
    param = TABLES[tool].param(name)
    value = _another(tool, mode, param)
    given = _with(tool, mode, param) | IN_WHICH_IT_SHOWS.get((tool, name), {}) | {name: value}
    files = outside.files()
    real = _run(tool, given, outside)
    outside.put_back(files)
    text = _run(tool, given | {name: str(value)}, outside)
    assert (text.seen == real.seen) is param.text_too


def _one(tool: str, mode: str | None, group: OneOf, *names: str) -> dict[str, Any]:
    """A step with only *names* of *group*, and with what they need."""
    params = {k: v for k, v in _needed(tool, mode).items() if k not in group.names}
    for name in names:
        param = TABLES[tool].param(name)
        beside = {k: v for k, v in _with(tool, mode, param).items() if k not in group.names}
        params |= beside | {name: _value(tool, mode, param)} | BESIDE.get((tool, name), {})
    return params


@pytest.mark.parametrize(
    ("tool", "mode", "group", "first", "second"),
    [
        pytest.param(tool, mode, group, *two, id="-".join([tool, *filter(None, [mode]), *two]))
        for tool, mode in TOOLS_AND_MODES
        for group in TABLES[tool].one_of
        if group.counts_in(mode)
        for two in itertools.combinations(group.names, 2)
    ],
)
def test_two_that_belong_together_do_what_the_table_says(
    tool: str, mode: str | None, group: OneOf, first: str, second: str, outside: Outside
) -> None:
    files = outside.files()

    def run(params: dict[str, Any]) -> Outcome:
        outcome = _run(tool, params, outside)
        outside.put_back(files)
        return outcome

    both = _one(tool, mode, group, first, second)
    one = run(_one(tool, mode, group, first))
    other = run(_one(tool, mode, group, second))
    assert _did_its_work(one) and _did_its_work(other)
    assert one.seen != other.seen
    outcome = run(both)
    given = {name: True if TABLES[tool].param(name).kind == "bool" else value for name, value in both.items()}
    problems = [problem for problem in _said(tool, given) if problem.key in group.names]
    if tool.split()[0] != "ask":
        assert [problem.is_error for problem in problems] == {
            "refused": [True], "first": [False], "all": []
        }[group.more]
    if group.more == "refused":
        assert _refused(outcome), (outcome.error, outcome.did)
    else:
        assert _did_its_work(outcome), outcome.error
        assert outcome.seen != other.seen
        assert (outcome.seen == one.seen) is (group.more == "first")
    for name in (first, second):  # `false` is as if it weren't there
        if TABLES[tool].param(name).kind == "bool":
            assert _did_its_work(run(both | {name: False}))


#: What many tools take as if it weren't there.
NOTHING: tuple[Any, ...] = ("", " ", [], {}, False, 0)


def _steps_with_nothing_in_one(tool: str, mode: str | None) -> Iterator[dict[str, Any]]:
    """Steps with nothing in a parameter, in the one that decides over it, or in
    another one of those that it belongs together with."""
    table = TABLES[tool]
    for value, param in itertools.product(NOTHING, table.params):
        if not param.counts_in(mode):
            continue
        given = _with(tool, mode, param)
        yield given | {param.name: value}
        if (when := param.only_with) is not None:
            yield given | {when.param: value}
            for other in table.param(when.param).values:
                yield _needed(tool, mode) | {when.param: other, param.name: value}
        for group in table.one_of:
            if param.name in group.names and group.counts_in(mode):
                yield dict.fromkeys(group.names, value) | given


@pytest.mark.parametrize(("tool", "mode"), CHECKED_BY_THE_TABLE)
def test_a_step_with_nothing_in_a_parameter_is_only_refused_where_the_tool_does_it(
    tool: str, mode: str | None, outside: Outside
) -> None:
    files = outside.files()
    for params in _steps_with_nothing_in_one(tool, mode):
        problems = _said(tool, params)
        if any(problem.is_strict for problem in problems):
            continue  # It never gets to the tool.
        errors = [problem.sentence for problem in problems if problem.is_error]
        if errors:
            outcome = _run(tool, params, outside)
            outside.put_back(files)
            assert not _did_its_work(outcome), (params, errors)


#: A step for each parameter with a limit on who may set it: only a document
#: that is run by its path gets it past the check.
LIMITED: dict[tuple[str, str], dict[str, Any]] = {
    ("comfyui", "image_dir"): {"image_output": "base64", "image_dir": "made"},
    ("comfyui", "image_output"): {"image_output": "path"},
    ("http", "headers"): {"headers": {"Authorization": {"secret": "github"}}},
    ("http", "save_to"): {"save_to": "made.bin"},
    ("http", "within"): {"save_to": "made.bin", "within": FOLDER},
    ("s3", "path"): {"mode": "get", "key": "a", "path": "made.bin"},
    ("sql", "url"): {"kind": "postgres", "sql": "select 1", "url": {"env": "SHOP_DB"}},
    ("systemone", "state_file"): {"state_file": "state.json", "within": FOLDER},
    ("systemone", "within"): {"state_file": "state.json", "within": FOLDER},
}

#: The same, where a plan that a model makes during a run is what's limited.
LIMITED_IN_A_PLAN: dict[tuple[str, str], dict[str, Any]] = {
    ("service", "command"): {"action": "start", "name": "a", "command": ["own"]},
    ("service", "env"): {"action": "start", "name": "a", "command": ["ls"], "env": {"PATH": "a"}},
    ("service", "shell"): {"action": "start", "name": "a", "command": "ls", "shell": True},
    ("shell", "allowed_commands"): {"command": "own", "allowed_commands": ["own"]},
}


def test_the_table_says_what_only_a_trusted_document_may_set() -> None:
    limited = {(tool, p.name) for tool, table in TABLES.items() for p in table.params if p.trusted_only}
    assert limited == LIMITED.keys() | LIMITED_IN_A_PLAN.keys()


@pytest.mark.parametrize(("tool", "name"), LIMITED)
def test_a_document_that_isnt_trusted_cant_set_it(tool: str, name: str, tmp_path: Path) -> None:
    project, elsewhere = tmp_path / "project", tmp_path / "elsewhere"
    project.mkdir()
    elsewhere.mkdir()
    needed = {k: v for k, v in _needed(tool, None).items() if k != "state"}
    given = {k: str(elsewhere) if v == FOLDER else v for k, v in LIMITED[tool, name].items()}
    orch = {"effects": [{"name": "a", "type": "tool", "provider": tool, "params": needed | given}]}

    def check(trusted: bool) -> None:
        compile_orchestration(
            orch=orch, document_dir=project, confinement_root=project, trusted=trusted
        )

    check(trusted=True)
    with pytest.raises(ValueError, match=r"limited document|own project"):
        check(trusted=False)


@pytest.mark.parametrize(("tool", "name"), LIMITED_IN_A_PLAN)
def test_a_plan_that_a_model_makes_cant_set_it(tool: str, name: str) -> None:
    params = LIMITED_IN_A_PLAN[tool, name]
    plan = {"effects": [{"name": "a", "type": "tool", "provider": tool, "params": params}]}
    [error] = generated_document_errors(
        plan, allowed_providers=None, allowed_shell_commands=frozenset({"ls"})
    )
    assert f"generated effect 'a' {'sets' if name in ('allowed_commands', 'shell') else 'starts'}" in error


def _names_in(source: str) -> set[str]:
    """The parameters that a module's code asks for by a name it writes out:
    also where no test gets to."""
    names: set[Any] = set()
    for node in ast.walk(ast.parse(source)):
        match node:
            case ast.Subscript(value=ast.Name(id="params"), slice=ast.Constant(value=name)):
                names.add(name)
            case ast.Call(
                func=ast.Attribute(value=ast.Name(id="params"), attr="get" | "pop"),
                args=[ast.Constant(value=name), *_],
            ):
                names.add(name)
            case ast.Compare(
                left=ast.Constant(value=name), comparators=[ast.Name(id="params")]
            ):
                names.add(name)
    return names


def test_a_question_has_the_keys_that_its_form_takes() -> None:
    names = {tool: [p.name for p in TABLES[tool].params] for tool in ("ask", *ENTRIES)}
    assert names["ask fields"] == list(form.FIELD_KEYS)
    assert names["ask options"] == list(form.OPTION_KEYS)
    beside_question = set(form.FIELD_KEYS) - {"when", "page"}
    assert set(names["ask"]) == {*form.FORM_KEYS, *beside_question}


@pytest.mark.parametrize("tool", TOOLS)
def test_the_table_has_each_name_in_the_tools_code(tool: str) -> None:
    module = sys.modules[type(build_plugin(plugin_name=tool, runtime={})).__module__]
    names = _names_in(Path(module.__file__ or "").read_text(encoding="utf-8"))
    assert names - REFUSED.get(tool, set()) <= {param.name for param in TABLES[tool].params}


@pytest.mark.parametrize("tool", TABLES)
def test_a_table_only_names_what_it_has(tool: str) -> None:
    table = TABLES[tool]
    names = [param.name for param in table.params]
    assert table.group in GROUPS
    assert len(set(names)) == len(names)
    assert table.default_mode is None or table.default_mode in table.mode_names
    for param in table.params:
        assert set(param.kinds) <= set(KINDS), param.name
        assert set(param.modes) <= set(table.mode_names), param.name
        if isinstance(param.needed, tuple):
            assert set(param.needed) <= set(param.modes or table.mode_names), param.name
        for when in (param.only_with, param.needed_with):
            if when is not None:
                other = table.param(when.param)
                assert set(when.values) <= set(other.values or when.values), param.name
        assert not param.each or param.kind in ("mapping", "list", "list[mapping]"), param.name
        assert not any(key.modes for key in param.each), param.name
        if param.values and param.default is not NO_DEFAULT:
            defaults = param.default if param.kind.startswith("list") else [param.default]
            assert set(defaults) <= set(param.values), param.name
    for group in table.one_of:
        assert set(group.names) <= set(names)
        assert set(group.modes) <= set(table.mode_names)
        assert group.more in ("refused", "first", "all")


@pytest.mark.parametrize("tool", TABLES)
def test_the_tables_words_are_sentences_in_simple_english(tool: str) -> None:
    table = TABLES[tool]
    said = [table.about, *(mode.about for mode in table.modes), *(p.about for p in table.params)]
    for sentence in said:
        assert sentence[0].isupper() or sentence[0] in "`(", sentence
        assert sentence.endswith("."), sentence
    for text in (*said, table.setup, *(p.default_about + p.trusted_only for p in table.params)):
        assert "\u2014" not in text and "\u2013" not in text, text


def test_the_table_says_which_tools_electricity_has() -> None:
    crates = ROOT / "electricity/crates"
    refusal = (crates / "electricity-bytecode/src/refusal.rs").read_text(encoding="utf-8")
    lists = re.findall(r"const TOOLS?_\w*PROVIDERS: &\[&str\] = &\[(.*?)\];", refusal, re.DOTALL)
    [allows] = re.findall(r"fn allows_provider\(.*?\n    \}\n", refusal, re.DOTALL)
    table = (crates / "electricity-bytecode/src/command_tools.rs").read_text(encoding="utf-8")
    commands = set(re.findall(r'^    \("(\w+)", &\[', table, re.MULTILINE))
    registry = (crates / "electricity-tools/src/registry.rs").read_text(encoding="utf-8")
    [builders] = re.findall(r"^fn builders\(\).*?^\}\n", registry, re.DOTALL | re.MULTILINE)
    for_tests = r'    #\[cfg\(feature = "test-tools"\)\]\n    \{\n.*?\n    \}\n'
    builders, removed = re.subn(for_tests, "", builders, flags=re.DOTALL)
    assert removed == 1

    ours = {tool for tool in TOOLS if TABLES[tool].electricity}
    # What it can build, and what it lets a document name.
    # (One that is built from the run's whole configuration has a constant for its name.)
    constants = dict(re.findall(r'^const (\w+): &str = "(\w+)";', registry, re.MULTILINE))
    whole = {constants[name] for name in re.findall(r"if normalized == ([A-Z_]+) \{", registry)}
    assert ours == commands | whole | set(re.findall(r'map\.insert\(\s*"(\w+)"', builders))
    named = re.findall(r'name == "(\w+)"', allows)
    assert ours == commands | set(named) | set(re.findall(r'"(\w+)"', " ".join(lists)))


@pytest.mark.parametrize("tool", [tool for tool, table in TABLES.items() if table.extra])
def test_a_tools_extra_can_be_installed(tool: str) -> None:
    project = (ROOT / "pyproject.toml").read_text(encoding="utf-8")
    extras = project.split("[project.optional-dependencies]")[1].split("\n[")[0]
    assert re.search(rf'^"?{re.escape(TABLES[tool].extra)}"? = \[', extras, re.MULTILINE)


@pytest.mark.parametrize("tool", TOOLS)
def test_a_tools_example_is_a_step_that_cof_check_takes(
    tool: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    table = TABLES[tool]
    [step] = yaml.safe_load(table.example)
    assert step["provider"] == tool
    params = step["params"]
    mode = params.get(table.mode_param, table.default_mode) if table.modes else None
    given = params.keys() | step.keys()  # `prompt` and `model` can stand beside `params`
    assert params.keys() <= {param.name for param in table.params if param.counts_in(mode)}
    assert {param.name for param in table.params if param.needed_in(mode)} <= given
    for group in table.one_of:
        assert not (group.needed and group.counts_in(mode)) or set(group.names) & given

    monkeypatch.chdir(tmp_path)
    Path("step.yml").write_text(f"effects:\n{indent(table.example.strip(), '  ')}\n")
    checked = CliRunner().invoke(app, ["check", "--skip-preflight", "--json", "step.yml"])
    assert checked.exit_code == 0, checked.output
    # One can show an input, or the text of an earlier step, which isn't there.
    for problem in json.loads(checked.stdout)["problems"]:
        if tool in TOOLS_OF_A_KIND and problem["code"] == "deprecated":
            continue
        assert problem["code"] == "unknown-state-path", problem
        assert re.search(r"'(prime|input)\.", problem["message"]), problem
    # `cof check` says nothing about other names, and they become an empty text.
    for name in re.findall(r"\{\{+\s*([^{}]*)", table.example):
        assert name.startswith(("prime.", "input.")), name


def test_http_says_how_a_header_names_a_secret() -> None:
    about = TABLES["http"].param("headers").about
    [reference] = re.findall(r"`(\{secret[^`]*)`", about)
    assert secret_ref_error(yaml.safe_load(reference.replace("<name>", "github"))) is None


def test_regex_says_how_a_replacement_names_a_group(outside: Outside) -> None:
    about = TABLES["regex"].param("replacement").about
    [group] = re.findall(r"`(\\+1)`", about)
    params = {"mode": "sub", "pattern": "(a)b", "input": "ab", "replacement": group}
    assert build_plugin(plugin_name="regex", runtime={}).execute(params=params).value == "a"


def test_http_says_how_to_read_an_answer_that_it_saves(outside: Outside) -> None:
    assert "With `save_to`, it can only be `auto`." in TABLES["http"].param("parse").about
    params = _needed("http", None) | {"save_to": "made.bin"}
    for parse in ("json", "text"):
        outcome = _run("http", params | {"parse": parse}, outside)
        assert "must be 'auto'" in str(outcome.error) and not outcome.did
    assert isinstance(_run("http", params | {"parse": "auto"}, outside).error, Reached | None)


@pytest.mark.parametrize("tool", ["ask", "ask fields"])
def test_ask_says_that_an_order_needs_options(tool: str, outside: Outside) -> None:
    assert "It needs `options`." in TABLES[tool].param("order").about
    params = _needed(tool, None) | {"type": "array", "order": True}
    assert _run(tool, params | {"options": ["a", "b"]}, outside).error is None
    refused = _run(tool, {k: v for k, v in params.items() if k != "options"}, outside)
    assert "is only for 'type: array' with 'options'" in str(refused.error)


#: Steps with a mistake that a check can't see, or that only the run fills in,
#: and what the tool says to it.
MISTAKES: list[tuple[str, dict[str, Any], str]] = [
    ("comfyui", {"prompt": "a", "image_output": "file"}, r"params\['image_output'\] must be one of .*'file'"),
    ("comfyui", {"prompt": "a", "image_dir": "../made"}, "outside the allowed base"),
    ("comfyui", {"prompt": "a", "image_dir": "../made", "image_output": "base64"}, "outside the allowed"),
    ("comfyui", {"prompt": "a", "seed": "many"}, r"params\['seed'\] must be a whole number, got 'many'"),
    ("comfyui", {"prompt": "a", "seed": "many", "reference_image": "a.png"}, "must be a whole number"),
    ("comfyui", {"prompt": "a", "steps": "many", "reference_image": "a.png"}, "'many'"),
    ("email_smtp", {"username": "ada"}, r"params\['username'\] needs params\['password'\]"),
    ("email_smtp", {"username": "ada", "password": ""}, r"params\['username'\] needs params\['password'\]"),
    ("ffmpeg", {"filter_complex": "null", "flags": "-an -vf null"}, r"filter of its own, '-vf', beside params\['filter_complex'\]"),
    ("ffmpeg", {"vf_drawtext": {"text": "a"}, "flags": "-lavfi null"}, r"'-lavfi', beside params\['vf_drawtext'\]"),
    ("ffmpeg", {"vf_drawtext": "hi"}, r"params\['vf_drawtext'\] must be a mapping, got str\. A template .* passes a mapping"),
    ("ffmpeg", {"filter_complex": "null", "vf_drawtext": ["hi"]}, r"params\['vf_drawtext'\] must be a mapping, got list"),
    ("gdrive", {"mode": "list", "query": ["report"]}, r"params\['query'\] must be a text, got list\.$"),
    ("gdrive", {"mode": "upload", "path": "notes.txt", "parent_id": 12}, r"params\['parent_id'\] must be a text, got int\. Put it in quotes"),
    ("github", {"mode": "create_issue", "title": "a", "labels": "bug"}, r"params\['labels'\] must be a list, got str\. A template"),
    ("github", {"mode": "create_issue", "title": "a", "labels": {"bug": 1}}, r"params\['labels'\] must be a list, got dict"),
    ("github", {"mode": "create_issue", "title": " "}, r"requires params\['title'\]"),
    ("github", {"mode": "get_pull", "number": 0}, r"requires params\['number'\]"),
    ("github", {"mode": "get_pull", "number": "many"}, r"params\['number'\] must be a whole number"),
    ("github", {"mode": "list_issues", "limit": "many"}, r"params\['limit'\] must be a whole number"),
    ("github", {"mode": "list_pulls", "state": "merged"}, r"params\['state'\] must be one of .*'merged'"),
    ("gpg", {"recipient": "ada"}, r"gpg encrypt: params\['input'\] required"),
    ("gpg", {"recipient": "ada", "inptu": "a"}, r"gpg encrypt: params\['input'\] required"),
    ("gpg", {"mode": "decrypt"}, r"gpg decrypt: params\['input'\] required"),
    ("gpg", {"mode": "sign", "input": None}, r"gpg sign: params\['input'\] required"),
    ("gpg", {"mode": "verify", "signature": "a"}, r"gpg verify: params\['input'\] required"),
    ("gpg", {"mode": "sign", "input": "a", "signer": 0x12345678}, r"params\['signer'\] must be a text, got int\. Put the key's id in quotes\."),
    ("gpg", {"mode": "sign", "input": "a", "signer": ["ada"]}, r"params\['signer'\] must be a text, got list\.$"),
    ("gpg", {"mode": "decrypt", "input": "a", "output": 2026}, r"params\['output'\] must be a text, got int\. Put it in quotes\."),
    ("gpg", {"mode": "sign", "input": "a", "from_path": True, "output": False}, r"params\['output'\] must be a text, got bool"),
    ("html_extract", {"input": "<a>", "selector": "a", "limit": "many"}, r"params\['limit'\] must be a whole number"),
    ("http", {"parse": "yaml"}, r"params\['parse'\] must be one of 'auto', 'json', 'text', got 'yaml'"),
    ("http", {"parse": 5}, r"params\['parse'\] must be one of 'auto', 'json', 'text', got 5"),
    ("http", {"params": "id=5"}, r"params\['params'\] must be a mapping, got str"),
    ("http", {"method": "DELETE", "params": [["id", 5]]}, r"params\['params'\] must be a mapping, got list"),
    ("linear", {"mode": "list_issues", "limit": "many"}, r"params\['limit'\] must be a whole number"),
    ("linear", {"mode": "list_issues", "team": 7}, r"params\['team'\] must be a text, got int"),
    ("linear", {"mode": "list_issues", "state": ["Done"]}, r"params\['state'\] must be a text, got list"),
    ("playwright", {"mode": "steps"}, "a list with at least one step"),
    ("playwright", {"mode": "steps", "steps": []}, "a list with at least one step"),
    ("playwright", {"mode": "steps", "steps": "click"}, "a list with at least one step"),
    ("playwright", {"mode": "steps", "steps": [{"action": "click", "selector": "a"}, "b"]}, r"steps\[1\] must be a dict"),
    ("playwright", {"mode": "steps", "steps": [{"action": "clik", "selector": "a"}]}, "unknown action 'clik'"),
    ("playwright", {"mode": "steps", "steps": [{"action": "click"}]}, "requires 'selector'"),
    ("process_list", {"limit": "many"}, r"params\['limit'\] must be a whole number"),
    ("rerank", {"top_k": "many"}, r"params\['top_k'\] must be a whole number"),
    ("rerank", {"candidates": [], "top_k": "many"}, r"params\['top_k'\] must be a whole number"),
    ("rss", {"limit": "many"}, r"params\['limit'\] must be a whole number"),
    ("rss", {"limit": "1.5"}, r"params\['limit'\] must be a whole number"),
    ("slack", {"mode": "history", "channel": "a", "limit": "many"}, r"params\['limit'\] must be a whole number"),
    ("slack", {"channel": "a", "text": "b", "thread_ts": 1700000000.123400}, r"params\['thread_ts'\] must be a text, got float\. Put it in quotes"),
    ("slack", {"channel": "a", "text": "b", "blocks": "[]"}, r"params\['blocks'\] must be a list, got str"),
    ("system_info", {"sections": ["cpu", "memry"]}, r"params\['sections'\] can only have .*'memry'"),
    ("vector_search", {"mode": "add", "documents": ["a", "b"], "ids": ["1"]}, r"params\['ids'\] needs one entry for each of the 2 documents, got 1"),
    ("vector_search", {"mode": "add", "documents": ["a"], "ids": []}, "got 0"),
    ("vector_search", {"mode": "add", "documents": ["a"], "metadatas": [{}, {}]}, "'metadatas'"),
    ("vector_search", {"mode": "add", "documents": ["a"], "embeddings": [[1], [2]]}, "'embeddings'"),
    ("vector_search", {"mode": "add", "documents": ["a"], "ids": '["1"]'}, r"params\['ids'\] must be a list, got str\. A template"),
    ("vector_search", {"mode": "add", "documents": ["a"], "ids": ""}, r"params\['ids'\] must be a list, got str"),
    ("vector_search", {"mode": "add", "documents": ["a"], "embeddings": "[[1]]"}, r"params\['embeddings'\] must be a list, got str"),
    ("vector_search", {"mode": "add", "documents": ["a"], "metadatas": {"year": 2026}}, r"params\['metadatas'\] must be a list, got dict"),
    ("vector_search", {"mode": "delete", "ids_to_delete": '["1"]', "where": {"year": 2026}}, r"params\['ids_to_delete'\] must be a list, got str\. A template"),
    ("vector_search", {"mode": "delete", "ids_to_delete": "", "where": {"year": 2026}}, r"params\['ids_to_delete'\] must be a list, got str"),
    ("vector_search", {"mode": "delete", "ids_to_delete": ["1"], "where": "year"}, r"delete: params\['where'\] must be a mapping, got str\. .* passes a mapping"),
    ("vector_search", {"mode": "delete", "ids_to_delete": ["1"], "where": []}, r"params\['where'\] must be a mapping, got list"),
    ("vector_search", {"mode": "query", "query_text": "a", "where": "year"}, r"query: params\['where'\] must be a mapping, got str"),
    ("vector_search", {"mode": "query", "query_embedding": [1], "where": ""}, r"params\['where'\] must be a mapping, got str"),
    ("vector_search", {"mode": "query"}, r"provide params\['query_text'\]"),
    ("vector_search", {"mode": "query", "query_text": "a", "top_k": "many"}, r"params\['top_k'\] must be"),
    ("vector_search", {"mode": "delete"}, r"provide params\['ids_to_delete'\]"),
    ("vector_search", {"mode": "ad"}, "unknown mode 'ad'"),
    ("wikipedia", {"mode": "sumary"}, "unknown mode 'sumary'"),
]  # fmt: skip


@pytest.mark.parametrize(("tool", "mistake", "said"), MISTAKES)
def test_a_mistake_is_refused_before_anything_is_done(
    tool: str, mistake: dict[str, Any], said: str, outside: Outside
) -> None:
    table = TABLES[tool]
    needed = {} if table.modes else _needed(tool, None)
    needed |= {p.name: _value(tool, None, p) for p in table.takes if p.needed is True and not p.modes}
    outcome = _run(tool, needed | mistake, outside)
    assert isinstance(outcome.error, ValueError)
    assert re.search(said, str(outcome.error)), outcome.error
    assert not outcome.did


@pytest.mark.parametrize(
    ("tool", "params", "name"),
    [
        ("html_extract", {"input": "<p>1</p><p>2</p>", "selector": "p"}, "limit"),
        ("process_list", {}, "limit"),
        ("rerank", {"query": "a", "candidates": ["a", "b"]}, "top_k"),
        ("rss", {"url": "feed.xml"}, "limit"),
    ],
)
def test_a_limit_from_a_template_counts(
    tool: str, params: dict[str, Any], name: str, outside: Outside
) -> None:
    def how_many(limit: Any) -> int:
        plugin = build_plugin(plugin_name=tool, runtime={})
        return len(plugin.execute(params=params | {name: limit}, timeout_seconds=5).value)

    assert [how_many(limit) for limit in ("1", " 1\n", 1, 2)] == [1, 1, 1, 2]
    # What a template gives that has nothing to fill in.
    assert [how_many(limit) for limit in ("", None, "0", 0)] == [2, 2, 2, 2]


def test_a_seed_from_a_template_counts(outside: Outside) -> None:
    def sent(**given: Any) -> Any:
        outcome = _run("comfyui", _needed("comfyui", None) | given, outside)
        assert outcome.error is None
        body = next(call[1]["data"] for call in outside.given if call[0].endswith("/prompt"))
        return json.loads(body)["prompt"]["3"]["inputs"]["seed"]

    assert [sent(seed=seed) for seed in ("7", 7, "0", 0)] == [7, 7, 0, 0]
    assert sent(seed="") == sent()


def test_comfyui_refuses_a_setting_that_doesnt_exist(outside: Outside) -> None:
    plugin = build_plugin(
        plugin_name="comfyui",
        runtime={"plugins": {"comfyui": CONFIG["comfyui"] | {"default_image_output": "file"}}},
    )
    with pytest.raises(ValueError, match=r"runtime\.plugins\.comfyui\.default_image_output must be"):
        plugin.execute(params={"prompt": "a"})
    assert not outside.touched


def test_comfyui_sends_a_reference_image_under_the_name_it_got(outside: Outside) -> None:
    params = _needed("comfyui", None) | {"reference_image": "a.png"}
    assert _run("comfyui", params, outside).error is None
    body = next(call[1]["data"] for call in outside.given if call[0].endswith("/prompt"))
    assert json.loads(body)["prompt"]["10"]["inputs"]["image"] == "a.png"


@pytest.mark.parametrize("parse", [None, "", " ", "AUTO", " json\n"])
def test_http_takes_a_parse_that_a_template_leaves_empty(parse: Any, outside: Outside) -> None:
    # The server says that its answer is JSON.
    params = _needed("http", None) | {"parse": parse}
    result = build_plugin(plugin_name="http", runtime={}).execute(params=params, timeout_seconds=5)
    assert isinstance(result.value, dict)


@pytest.mark.parametrize("nothing", [None, "", [], {}])
def test_http_takes_params_that_a_template_leaves_empty(nothing: Any, outside: Outside) -> None:
    needed = _needed("http", None)
    assert _run("http", needed | {"params": nothing}, outside).error is None
    assert outside.given[0][0] == needed["url"]


#: What each did before with an empty text, as a template can give it.
EMPTY_TEXTS = [
    ("ffmpeg", {}, "vf_drawtext", None),
    ("gdrive", {"mode": "list"}, "query", "'q': ''|q=''"),
    ("gdrive", {"mode": "upload", "path": "notes.txt"}, "parent_id", "'parents': \\[''\\]"),
    ("github", {"mode": "create_issue", "title": "a"}, "labels", None),
    ("gpg", {"mode": "sign", "input": "a"}, "signer", None),
    ("gpg", {"mode": "decrypt", "input": "a"}, "output", None),
    ("linear", {"mode": "list_issues"}, "team", "'team': {'key': {'eq': ''}}"),
    ("linear", {"mode": "list_issues"}, "state", "'state': {'name': {'eq': ''}}"),
    ("slack", {"channel": "a", "text": "b"}, "thread_ts", "thread_ts=''"),
    ("slack", {"channel": "a", "text": "b"}, "blocks", None),
]


@pytest.mark.parametrize(("tool", "params", "name", "sent"), EMPTY_TEXTS)
def test_an_empty_text_stays_what_it_was(
    tool: str, params: dict[str, Any], name: str, sent: str | None, outside: Outside
) -> None:
    needed = _needed(tool, None) if not TABLES[tool].modes else {}
    needed |= {"repo": "ada/notes"} if tool == "github" else {}
    without, null, empty = (
        _run(tool, needed | params | given, outside) for given in ({}, {name: None}, {name: ""})
    )
    assert without.error is null.error is empty.error is None
    assert without.seen == null.seen
    if sent is None:
        assert empty.seen == without.seen
    else:
        assert re.search(sent, empty.seen) and not re.search(sent, without.seen)


def test_vector_search_deletes_only_what_both_match(outside: Outside) -> None:
    delete = {"mode": "delete", "collection": "a"}
    ids, where = {"ids_to_delete": [7]}, {"where": {"year": 2026}}
    for given, expected in (
        (ids | where, {"ids": ["7"], "where": {"year": 2026}}),
        (ids | {"where": None}, {"ids": ["7"]}),
        (where | {"ids_to_delete": None}, where),
    ):
        assert _run("vector_search", delete | given, outside).error is None
        collection = outside.library("chromadb").PersistentClient().get_or_create_collection()
        collection.delete.assert_called_once_with(**expected)


def test_vector_search_takes_the_vector_of_one_document(outside: Outside) -> None:
    add = {"mode": "add", "collection": "a", "documents": ["a"], "ids": [7]}
    for embeddings in ([0.5, 1.5], [[0.5, 1.5]]):
        assert _run("vector_search", add | {"embeddings": embeddings}, outside).error is None
        collection = outside.library("chromadb").PersistentClient().get_or_create_collection()
        collection.add.assert_called_once_with(
            documents=["a"], ids=["7"], embeddings=[[0.5, 1.5]]
        )


@pytest.mark.parametrize("given", [{}, {"username": "", "password": ""}, {"username": None}])
def test_an_email_without_a_username_is_sent_without_a_login(
    given: dict[str, Any], outside: Outside
) -> None:
    assert _run("email_smtp", _needed("email_smtp", None) | given, outside).error is None
    server = outside.library("smtplib").SMTP.return_value.__enter__.return_value
    server.sendmail.assert_called_once()
    server.login.assert_not_called()


@pytest.mark.parametrize(
    ("params", "beside"),
    [
        ({"recipient": "ada"}, "notes.txt.asc"),
        ({"recipient": "ada", "armor": False}, "notes.txt.gpg"),
        ({"mode": "sign"}, "notes.txt.asc"),
        ({"mode": "sign", "armor": "false"}, "notes.txt.gpg"),
        ({"mode": "sign", "detached": True}, "notes.txt.asc"),
        ({"mode": "sign", "detached": True, "armor": False}, "notes.txt.sig"),
    ],
)
def test_gpg_says_where_the_file_beside_the_input_is_and_replaces_none(
    params: dict[str, Any], beside: str, outside: Outside
) -> None:
    gpg = build_plugin(plugin_name="gpg", runtime={})
    params = params | {"input": "notes.txt", "from_path": True}
    assert gpg.execute(params=params, timeout_seconds=5).value == beside
    [(_, command, *_)] = outside.given
    assert command[-3:] == ["--output", beside, "notes.txt"]

    outside.start_over()
    Path(beside).write_text("an earlier one", encoding="utf-8")
    with pytest.raises(ValueError, match=re.escape(f"would replace {beside!r}")):
        gpg.execute(params=params, timeout_seconds=5)
    assert not outside.touched
    # Whoever names the file knows that it is there.
    assert gpg.execute(params=params | {"output": beside}, timeout_seconds=5).value == beside


def test_gpg_takes_an_empty_text_that_is_written(outside: Outside) -> None:
    assert _run("gpg", {"recipient": "ada", "input": ""}, outside).error is None
    [(_, _, options, _)] = outside.given
    assert options["input"] == ""


def test_gpg_verifies_a_file_that_has_the_signed_text_inside(outside: Outside) -> None:
    params = {"mode": "verify", "signature": "notes.txt", "from_path": True}
    assert _run("gpg", params, outside).error is None
    [(_, command, *_)] = outside.given
    assert command[-2:] == ["--verify", "notes.txt"]
