#!/usr/bin/env python3
"""What Circuitry's own `gpg`, `diff_patch` and `pdf_render` answer: the result
or the error of each call below, recorded from the real plugins, for
`electricity-tools`' ports to give too (`tests/gpg_diff_pdf_corpus.rs`).

The commands are one small shell script under every name (`FAKE`), found through
`PATH`. It prints its arguments, and the content of a temporary file or its
standard input, so a result says exactly what ran.

`<root>` stands for the temporary folder a corpus run makes, and `<temp>` for a
temporary file or folder a plugin makes in it.

Must be run with Python 3.11, as CI does.

Usage: python3 generate_gpg_diff_pdf_corpus.py [--check]
"""

from __future__ import annotations

import json
import os
import random
import re
import sys
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

from circuitry.plugins._subprocess import ProcessExitError
from circuitry.plugins.factory import PLUGIN_REGISTRY

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "electricity-tools"
    / "tests"
    / "golden"
    / "gpg_diff_pdf_corpus.json"
)

FAKE = r"""#!/bin/sh
for arg in "$@"; do
  printf '%s\n' "$arg"
  case "$arg" in
    *.patch|*/sig.asc|*/data.txt|*/input.html|*/passphrase) printf '['; /bin/cat "$arg"; printf ']\n';;
    *stdin*) printf '['; /bin/cat; printf ']\n';;
    *slow*) exec /bin/sleep 20;;
    *mute*) exit 4;;
    *fail*) printf ' no: PLACEHOLDER-ONE \n' >&2; exit 3;;
  esac
done
printf 'note: PLACEHOLDER-ONE\n' >&2
"""

#: The folders `PATH` can name, and the commands in each.
FOLDERS = {"first": ["gpg", "patch", "weasyprint"], "second": ["gpg2", "wkhtmltopdf"], "none": []}

PATCH = "--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-a\n+b\n"
HTML = "<h1>Grüße</h1>\n"


def _gpg_calls() -> list[tuple[dict[str, Any], str]]:
    key = {"passphrase": "PLACEHOLDER-ONE"}
    calls: list[dict[str, Any]] = [
        {},
        {"mode": "explode"},
        {"mode": 5},
        {"mode": "ENCRYPT", "recipient": "stdin@x", "input": "héllo\n"},
        {"mode": None, "recipient": "stdin@x"},
        {"recipient": "a@x", "armor": "false", "output": "stdin.gpg", "input": "x"},
        {"recipient": "a@x", "armor": None, "output": 7, "input": "x"},
        {"recipient": 5, "input": "x"},
        {"recipient": "", "input": "x"},
        {"recipient": "a@x", "input": 5},
        {"mode": None, "recipient": "stdin@x", "input": ""},
        {"recipient": "a@x", "input": None},
        {"mode": "decrypt"},
        {"mode": "sign", "output": "a.sig"},
        {"recipient": "a@x", "from_path": True},
        {"recipient": "a@x", "from_path": True, "input": "b//c.txt"},
        {"recipient": "a@x", "from_path": True, "input": "b.txt", "armor": False},
        {"recipient": "a@x", "from_path": True, "input": "<root>/there.txt"},
        {"recipient": "a@x", "from_path": True, "input": "<root>/there.txt", "armor": False},
        {"recipient": "a@x", "from_path": True, "input": "<root>/there.txt", "output": 7},
        {"recipient": "a@x", "from_path": True, "input": "<root>/there.txt", "output": "o.asc"},
        {"mode": "sign", "from_path": True, "input": "<root>/there.txt"},
        {"mode": "sign", "from_path": True, "input": "b.txt", "armor": False},
        {"mode": "sign", "from_path": True, "input": "b.txt", "armor": False, "detached": True},
        {"mode": "sign", "from_path": True, "input": "<root>/there.txt", "detached": True},
        {"mode": "decrypt", "from_path": True, "input": "<root>/there.txt"},
        {"recipient": "a@x", "from_path": "yes", "input": "~/plain.txt", **key},
        {"recipient": "a\u0000b", "input": "x"},
        {"recipient": "fail@x", "input": "x", **key},
        {"recipient": "fail@x", "input": "x"},
        {"recipient": "mute@x", "input": "x", **key},
        {"recipient": "slow@x", "input": "x", **key},
        {"mode": "decrypt", "input": "x", **key},
        {"mode": "decrypt", "input": "x", "output": "stdin.txt", "armor": True, **key},
        {"mode": "decrypt", "input": "x", "passphrase": 12},
        {"mode": "decrypt", "input": "x", "passphrase": ""},
        {"mode": "decrypt", "input": "x", "passphrase": " PLACEHOLDERé€\t" + " " * 3},
        {"mode": "decrypt", "input": "x", "passphrase": "PLACEHOLDER\nTWO"},
        {"mode": "decrypt", "input": "x", "passphrase": "PLACEHOLDER\u0000TWO"},
        {"mode": "sign", "input": "x", "signer": "stdin@x", "detached": "true", **key},
        {"mode": "sign", "input": "x", "signer": 5, "detached": 0},
        {"mode": "sign", "input": "x", "signer": 0},
        {"mode": "sign", "input": "x", "signer": ["a@x"]},
        {"mode": "sign", "input": "x", "signer": ""},
        {"mode": "sign", "input": "x", "signer": None},
        {"mode": "sign", "input": "x", "signer": 1.5, "output": 7},
        {"mode": "sign", "output": 7},
        {"mode": "decrypt", "input": "x", "output": False},
        {"mode": "decrypt", "input": "x", "output": {"a": "b"}},
        {"mode": "decrypt", "input": "x", "output": ""},
        {"mode": "sign", "input": "", "from_path": True},
        {"mode": "verify", "input": "x"},
        {"mode": "verify", "signature": "SIG", "input": "text\n", **key},
        {"mode": "verify", "signature": "SIG", "input": 5},
        {"mode": "verify", "signature": "SIG"},
        {"mode": "verify", "signature": "SIG", "input": "x", "output": 7, "signer": 7},
        {"mode": "verify", "signature": "~/a.sig", "input": "b//c/./d.txt", "from_path": True},
        {"mode": "verify", "signature": "a.sig", "from_path": True, "output": "fail", **key},
        {"mode": "verify", "signature": "a.sig", "from_path": True, "output": "slow"},
    ]
    others = [({"recipient": "a@x", "input": "x"}, folder) for folder in ("second", "none")]
    return [(call, "first") for call in calls] + others


def _pdf_calls() -> list[tuple[dict[str, Any], str]]:
    page = {"input": HTML, "output": "<root>/pages/new/page.pdf"}
    calls: list[dict[str, Any]] = [
        {},
        {"output": ""},
        {"output": 5, "input": HTML},
        {"output": "a.pdf"},
        {"output": "a.pdf", "input": 5},
        page,
        {**page, "base_url": "https://example.com/"},
        {**page, "base_url": 5},
        {**page, "from_path": True, "input": "~/page.html"},
        {**page, "from_path": True, "input": "fail.html"},
        {**page, "from_path": True, "input": "mute.html"},
        {**page, "from_path": True, "input": "slow.html"},
        {**page, "from_path": True, "input": "a\u0000b"},
        {**page, "output": "<root>/first/gpg/page.pdf"},
    ]
    others = [({**page, "base_url": "u"}, "second"), (page, "none"), ({"output": "a.pdf"}, "none")]
    return [(call, "first") for call in calls] + others


def _texts() -> list[tuple[str, str]]:
    """Pairs of texts whose diff takes every way through `difflib`."""
    lines = "".join(f"line {i}\n" for i in range(30))
    pairs = [
        ("", ""),
        ("", "a\n"),
        ("a\n", ""),
        ("a\n", "a\n"),
        ("a", "a\n"),
        ("a\nb\nc\n", "a\nx\nc\n"),
        ("a\r\nb\rc\n", "a\nb\rc\n"),
        ("a\x0bb\x0cc\x1cd\x1de\x1ef\x85g h i", "a\x0bb\x0cX\x1cd\x1de\x1ef\x85g Y i"),
        (lines, lines.replace("line 3\n", "").replace("line 25\n", "new\nnewer\n")),
        (lines, lines.replace("line 10\n", "x\n").replace("line 17\n", "y\n")),
    ]
    numbers = random.Random(1045)
    for size, kinds in ((8, 3), (30, 5), (60, 12), (199, 20), (200, 20), (260, 90)):
        old = [numbers.randrange(kinds) for _ in range(size)]
        new = [n if numbers.random() < 0.7 else numbers.randrange(kinds) for n in old]
        cut = numbers.randrange(size)
        new = new[:cut] + new[cut + 3 :] + [numbers.randrange(kinds)]
        pairs.append(("".join(f"{n}\n" for n in old), "".join(f"{n}\n" for n in new)))
    return pairs


def _diff_patch_calls() -> list[tuple[dict[str, Any], str]]:
    calls: list[dict[str, Any]] = [{"from": old, "to": new} for old, new in _texts()]
    old, new = _texts()[8]
    contexts = (0, 1, 2, 12, 100, -1, -4, "2", " 1 ", True, 1.9, None, "two", [])
    calls += [{"mode": "DIFF", "from": old, "to": new, "context": n} for n in contexts]
    ab = {"from": "a\n", "to": "b\n"}
    apply = {"mode": "patch", "patch": PATCH, "target": "a.txt"}
    calls += [
        {**ab, "from_label": "old.txt", "to_label": 5},
        {**ab, "from_label": "", "to_label": None},
        {"to": "b"},
        {"from": "a"},
        {"from": 5, "to": "b", "context": "two"},
        {**ab, "from": "<root>/first/gpg", "from_path": True, "to_path": "no"},
        {**ab, "to": "<root>/lines.txt", "to_path": "1"},
        {**ab, "to": "<root>/latin.txt", "to_path": True},
        {**ab, "from": "missing/a.txt", "from_path": True},
        {**ab, "from": "<root>", "from_path": True},
        {"mode": "merge"},
        {"mode": "patch"},
        {"mode": "patch", "patch": PATCH},
        {"mode": "patch", "patch": "", "target": "a.txt"},
        {"mode": "patch", "patch": PATCH, "target": 5},
        apply,
        {**apply, "target": "fail.txt"},
        {**apply, "target": "mute.txt"},
        {**apply, "target": "slow.txt"},
        {**apply, "target": "a\u0000b"},
    ]
    return [(call, "first") for call in calls] + [(apply, "none"), (ab, "none")]


def _replace(value: Any, change: Any) -> Any:
    if isinstance(value, str):
        return change(value)
    if isinstance(value, list):
        return [_replace(item, change) for item in value]
    if isinstance(value, dict):
        return {key: _replace(item, change) for key, item in value.items()}
    return value


def _limit(params: dict[str, Any]) -> int:
    """How long the call may take, in seconds: short for the ones that are to
    run into it, and out of the way of all others on a busy machine."""
    return 1 if "slow" in json.dumps(params) else 60


def _answer(provider: str, params: dict[str, Any]) -> dict[str, Any]:
    plugin = PLUGIN_REGISTRY[provider]({})
    try:
        result = plugin.execute(params=params, timeout_seconds=_limit(params))
    except Exception as exc:
        code = exc.exit_code if isinstance(exc, ProcessExitError) else None
        return {"error": type(exc).__name__, "message": str(exc), "exit_code": code}
    names = ("value", "raw", "stdout", "stderr", "exit_code")
    return {name: getattr(result, name) for name in names}


def build_corpus() -> dict[str, Any]:
    calls = [("gpg", *call) for call in _gpg_calls()]
    calls += [("pdf_render", *call) for call in _pdf_calls()]
    calls += [("diff_patch", *call) for call in _diff_patch_calls()]
    files = {"lines.txt": b"b\r\nc\rd\n".hex(), "latin.txt": b"caf\xe9\n".hex()}
    files["there.txt.asc"] = b"an earlier one".hex()
    cases = []
    with tempfile.TemporaryDirectory() as root:
        for folder, names in FOLDERS.items():
            (Path(root) / folder).mkdir()
            for name in names:
                command = Path(root) / folder / name
                command.write_text(FAKE, encoding="utf-8")
                command.chmod(0o755)
        for name, content in files.items():
            (Path(root) / name).write_bytes(bytes.fromhex(content))
        temp = Path(root) / "temp"
        temp.mkdir()

        def shown(text: str) -> str:
            return re.sub(r"<root>/temp/tmp\w+(\.patch)?", "<temp>", text.replace(root, "<root>"))

        for provider, params, folder in calls:
            env = {"PATH": f"{root}/{folder}", "HOME": f"{root}/home"}
            real = _replace(params, lambda text: text.replace("<root>", root))
            with mock.patch.dict(os.environ, env), mock.patch.object(tempfile, "tempdir", str(temp)):
                answer = _answer(provider, real)
            limit = _limit(params)
            case = {"provider": provider, "params": params, "folder": folder, "timeout": limit}
            cases.append({**case, "answer": _replace(answer, shown)})
    return {"fake": FAKE, "folders": FOLDERS, "files": files, "cases": cases}


def main() -> int:
    data = (json.dumps(build_corpus(), indent=1) + "\n").encode("utf-8")
    if "--check" in sys.argv[1:]:
        current = OUTPUT.read_bytes() if OUTPUT.exists() else b""
        if current != data:
            print(f"{OUTPUT} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_bytes(data)
    print(f"wrote {OUTPUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
