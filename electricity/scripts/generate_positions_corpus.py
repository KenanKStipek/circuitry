#!/usr/bin/env python3
"""Where `cof` finds every node of a document, for `electricity-yaml`'s
`tests/positions_corpus.rs` to compare with its own places (issue #1024).

One line per key and value: its path, then `line:column@byte` of its start
and end, from 0 (`*` before it for an alias), then the same for each word of
a scalar's own text, which is what a place inside a template needs. The short
texts are written out in full; a bundled document has the SHA-256 of its
lines.

Usage: python3 generate_positions_corpus.py [--check]
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
from pathlib import Path

from circuitry.core.positions import Document, Node, compose_with_positions

ELECTRICITY = Path(__file__).resolve().parent.parent
CURATION = ELECTRICITY.parent / "src" / "circuitry" / "curation"
OUTPUT = ELECTRICITY / "crates" / "electricity-yaml" / "tests" / "golden" / "positions_corpus.json"

TEXTS = {
    "empty": "",
    "only a comment": "# nothing\n",
    "a scalar alone": "  hello  # there\n",
    "comments and blank lines": "# a\na: x # c\n\n# d\nb:\n  - 1\n\n  # e\n  - k: v\n\nc: 2\n",
    "values left out": "a:\nb: ~\nc:\n  -\n  - x\n  -\nd: &e\ne: !!str\nf:\n",
    "flow notation": "a: { b: 1, 'c': [x, {d}, ], }\ne: [ ]\nf: {}\ng: [a: b, c]\n{h: 1}: 2\n",
    "flow over several lines": "a: [1, # one\n  2,\n\n  {b: c,\n   d: e}\n ]\n",
    "json": '{"name": "x", "effects": [{"type": "tool", "n": null}]}\n',
    "literal blocks": "a: |\n  one\n    two\n\n  three\n\n\nb: |-\n  x\nc: |+\n  y\n\n# d\ne: |2\n    z\n   w\n",
    "folded blocks": "a: >\n  one\n  two\n\n\n  three\n    four\n    five\n  six\nb: >- # why\n\n  x\n\n  y\n",
    "an empty block": "a: |\nb: >-\nc: |+\n\n\nd: 1\n",
    "a block at the end without a line break": "a:\n  - |\n    x {{ y }}",
    "long plain text": "a: one\n  two  three\n\n  four   \nb: x#y\n",
    "single quotes": "a: 'it''s one\n  two\n\n\n  three' # c\nb: ''\n'c d': ' e '\n",
    "double quotes": 'a: "\\u00e9 one\\n \\"two\\x41\\\n   \\ three\n\n  four" \nb: "\\U0001F600 x"\n',
    "anchors, aliases and merge keys": (
        "base: &b !!map\n  k: &v 1\nuse: *b\nmerged:\n  <<: *b\n  l: *v\n"
        "all:\n  <<: [*b, {m: 2}]\n&x y: *v\nlist: [*v, *b]\n"
    ),
    "tags": "a: !!str 1\nb: !<tag:yaml.org,2002:int> 2\nc: ! x\nd: !!seq\n  - 1\n",
    "Windows line endings": "a: x\r\n\r\nb: |\r\n  one\r\n  two\r\nc: 'd\r\n  e'\r\n",
    "old Mac line endings and a mixed text": "a: x\rb: y\r\nc:\n  - z\r",
    "tabs": "a: x y\nc: |\n  a\tb\n  \tc\nd: \"a\tb\t\n  c\"\ne: >\n  f\tg\n  \th\n  i\n",
    "beyond ASCII": "naïve: \"é😀\" # ü\nb: 日本語 です\nc: |\n  – {{ input.größe }}\nd: ['ß', é]\n",
    "a byte-order mark": "\ufeffa: é\nb: 1\n",
    "a document start and end": "%YAML 1.1\n---\na: 1\n...\n",
    "a value beside the document start": "--- {a: 1}\n",
    "explicit keys": "? a\n: b\n? c\n? - d\n  - e\n: f\n",
    "explicit keys in a list": "a: [? b : c, d, ? e, {? f : g}, ? {h: i} : j, k]\n{l: m}: [n]\n",
    "question marks in flow notation": "a: {b: really? yes, ? c : ?d, e?f: [x?, ?]} # g?\nh: [i? j,\n  k?]\n",
    "steps without indentation": "effects:\n- type: tool\n  name: a\n-\n  type: use\nfinally:\n- x\n",
}


def lines_of(document: Document) -> list[str]:
    lines: list[str] = []

    def place(start: int, end: int) -> str:
        a, b = document.position(start), document.position(end)
        return f"{a.line}:{a.column}@{a.offset}-{b.line}:{b.column}@{b.offset}"

    def walk(node: Node, path: str) -> None:
        words = []
        if node.kind == "scalar":
            text_map = document.text_map(node)
            words = [
                place(*text_map.source(*word.span()))
                for word in re.finditer(r"[^ \t\n]+", node.text)
            ]
        star = "*" if node.kind == "alias" else ""
        lines.append(" ".join([path or ".", star + place(node.start, node.end), *words]))
        for index, item in enumerate(node.items):
            walk(item, f"{path}[{index}]")
        for index, (key, value) in enumerate(node.pairs):
            walk(key, f"{path}.{index}k")
            walk(value, f"{path}.{index}v")

    if document.root is not None:
        walk(document.root, "")
    return lines


def main() -> int:
    texts = [
        {"name": name, "text": text, "lines": lines_of(compose_with_positions(text))}
        for name, text in TEXTS.items()
    ]
    bundled = {}
    for path in sorted(CURATION.rglob("*.yml")):
        lines = lines_of(compose_with_positions(path.read_bytes().decode("utf-8")))
        digest = hashlib.sha256("\n".join(lines).encode()).hexdigest()
        bundled[path.relative_to(CURATION).as_posix()] = {"nodes": len(lines), "sha256": digest}
    text = json.dumps({"texts": texts, "bundled": bundled}, indent=1, ensure_ascii=False) + "\n"
    if "--check" in sys.argv[1:]:
        if not OUTPUT.exists() or OUTPUT.read_text(encoding="utf-8") != text:
            print(f"{OUTPUT.name} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
