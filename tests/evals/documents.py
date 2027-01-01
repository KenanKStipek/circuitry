"""Documents and files for the tests of ``cof eval``."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import yaml


def write(folder: Path, name: str, data: Any) -> Path:
    path = folder / name
    path.write_text(data if isinstance(data, str) else yaml.safe_dump(data, sort_keys=False))
    return path


def prompt(name: str, **more: Any) -> dict[str, Any]:
    return {"name": name, "type": "prompt", "template": f"{name}?", **more}


def text(name: str, template: str = "x", **more: Any) -> dict[str, Any]:
    return {"name": name, "type": "yield", "template": template, **more}


def shell(name: str, command: str = "touch", *args: str, **more: Any) -> dict[str, Any]:
    params = {"command": command, "args": list(args), "allowed_commands": [command]}
    return {"name": name, "type": "tool", "provider": "shell", "params": params, **more}


def ask(name: str, **params: Any) -> dict[str, Any]:
    return {
        "name": name,
        "type": "tool",
        "provider": "ask",
        "params": {"question": "Really?", "options": ["yes", "no"], **params},
    }


def group(name: str | None, *effects: dict[str, Any], **more: Any) -> dict[str, Any]:
    named = {} if name is None else {"name": name}
    return {**named, "type": "dynamic", "effects": list(effects), **more}


def branch(
    name: str | None, then: list[dict[str, Any]], other: list[dict[str, Any]], mode: str = "cel"
) -> dict[str, Any]:
    conditions = {
        "cel": {"mode": "cel", "expr": "true"},
        "model": {"mode": "model", "template": "Is it?"},
        "decision": {"mode": "decision", "model": "m", "question": "Is it?", "state": {}},
    }
    named = {} if name is None else {"name": name}
    return {**named, "type": "if", "if": conditions[mode], "then": then, "else": other}


def each(name: str | None, *body: dict[str, Any], **more: Any) -> dict[str, Any]:
    named = {} if name is None else {"name": name}
    return {**named, "type": "loop", "each": {"in": "input.items"}, "body": list(body), **more}
