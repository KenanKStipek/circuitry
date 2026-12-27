#!/usr/bin/env python3
"""What a yes to a library's document covers, over random trees of documents.

`cof trust` records a consent under a digest that `cli/document_consent.py`
computes of a document and all that it uses; electricity looks the same digest
up (`electricity_compiler::library`). The two have to be byte for byte the
same, or a yes given to one engine says nothing to the other.

Each case is a tree: the user's own folder, two folders that are libraries, the
cache of a fetched repository, a repository that was never fetched, and
documents in them that name each other in every way there is (`path:`, `ref:`,
`orchestration:`, `inline:`, prompt files, links, manifests, profiles, circles).
Written down for every document of it: the digests, the files they are of, and
the capabilities that it is asked about for.

Usage: python3 generate_consent_corpus.py [--check]
       python3 generate_consent_corpus.py --seed 7 --cases 3000 --out FILE
         (for as many others as you like:
         CONSENT_CORPUS=FILE cargo test -p electricity-compiler --test consent_corpus)
"""

from __future__ import annotations

import argparse
import json
import os
import random
import sys
import tempfile
from pathlib import Path
from typing import Any

from circuitry.cli.document_consent import (
    approval_for,
    ref_child_requirements,
    required_capabilities,
)
from circuitry.cli.registry import _curation_dir
from circuitry.core.cycle_check import load_orch
from circuitry.core.prompt_files import document_path

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates" / "electricity-compiler" / "tests" / "golden" / "consent.json"
)  # fmt: skip
SEED = 1045
CASES = 30

#: Where documents are. The first is the user's own folder.
FOLDERS = ("own", "shelf", "shelf/sub", "other", "cache/hub/abc", "cache/hub/abc/sub")
NAMES = tuple(f"d{number}" for number in range(4))
TOOLS = ("shell", "http", "fs", "env_vars", "json", "hash")
BUNDLED = ("utilities/critique", "critique", "learn/http", "agents/agent-loop", "curation:refine")
SOURCES = [
    {"type": "folder", "name": "shelf", "path": "<root>/shelf"},
    {"type": "github", "name": "hub", "repo": "owner/hub", "cache_dir": "<root>/cache"},
    {"type": "curation"},
    {"type": "folder", "name": "other", "path": "<root>/other"},
    {"type": "github", "name": "never", "repo": "owner/never", "cache_dir": "<root>/cache"},
]
#: How the bundled library's folder is called on electricity.
BUNDLED_ROOT = "/(circuitry)/curation"


class Tree:
    """One random case."""

    def __init__(self, rng: random.Random) -> None:
        self.rng = rng
        self.files: dict[str, str] = {"cache/hub/index.json": '{"sha": "abc"}'}
        self.links: dict[str, str] = {}
        for folder in FOLDERS:
            for name in NAMES:
                if rng.random() < 0.7:
                    suffix = rng.choice((".yml", ".yml", ".yaml", ".json"))
                    self.files[f"{folder}/{name}{suffix}"] = json.dumps(self.document())
            if rng.random() < 0.5:
                self.files[f"{folder}/p{rng.randrange(2)}.md"] = rng.choice(("one", "two\r\n"))
            if rng.random() < 0.25:
                profile = f"{folder}/profiles/{rng.choice(('fast.yml', 'slow.yaml', 'no.txt'))}"
                self.files[profile] = "model: m"
            if rng.random() < 0.15:
                self.files[f"{folder}/config.json"] = "{}"
        for folder in ("shelf", "other", "cache/hub/abc"):
            if rng.random() < 0.3:
                self.files[f"{folder}/manifest.json"] = json.dumps(self.manifest(folder))
        for folder in FOLDERS:
            if rng.random() < 0.4:
                target = rng.choice([*self.files, "nowhere.yml", f"{folder}/l.yml"])
                name = rng.choice(("l.yml", "l.yaml", "d0.yml", "l.json"))
                if f"{folder}/{name}" not in self.files:
                    self.links[f"{folder}/{name}"] = os.path.relpath(target, folder)
        sources = SOURCES[:]
        if rng.random() < 0.3:
            rng.shuffle(sources)
        self.runtime = {"library": {"sources": sources[: rng.choice((3, 5, 5))]}}

    def manifest(self, folder: str) -> dict[str, Any]:
        entries = [
            {"file": f"{name}.yml", "name": self.rng.choice((*NAMES, "a/d1", "fancy-name", ""))}
            for name in self.rng.sample(NAMES, 2)
        ]
        return {self.rng.choice(("entries", "orchestrations")): entries}

    def document(self, depth: int = 0) -> dict[str, Any]:
        effects = [self.effect(depth) for _ in range(self.rng.randrange(4))]
        document: dict[str, Any] = {"effects": effects}
        if self.rng.random() < 0.2:
            document["prompts"] = {"voice": self.prompt()}
        if self.rng.random() < 0.15:
            document["finally"] = [self.effect(depth)]
        return document

    def prompt(self) -> Any:
        folder = self.rng.choice(("", "", "sub/", "../", "../sub/"))
        return self.rng.choice(("text", {"file": f"{folder}p{self.rng.randrange(2)}.md"}))

    def path(self) -> str:
        folder = self.rng.choice(
            ("", "", "", "sub/", "../", "./sub/../", "../other/", "../../own/", "../shelf/")
        )
        return folder + self.rng.choice((*NAMES, "l")) + self.rng.choice((".yml", ".yml", ".yaml", ".json"))

    def ref(self) -> str:
        name = self.rng.choice((*NAMES, "l", "sub/d1", "sub/d2", "fancy_name", "nothing"))
        source = self.rng.choice(("", "", "shelf:", "hub:", "other:", "never:", "nobody:"))
        return self.rng.choice((source + name, source + name, *BUNDLED))

    def effect(self, depth: int) -> dict[str, Any]:
        rng = self.rng
        kind = rng.choice(("tool", "yield", "ref", "ref", "path", "path", "old", "inline", "box"))
        if kind == "tool":
            params = {"from_path": True} if rng.random() < 0.2 else {}
            return {"type": "tool", "provider": rng.choice(TOOLS), "params": params}
        if kind == "yield" or depth > 1:
            return {"type": "yield", "template": self.prompt()}
        if kind == "ref":
            return {"type": "use", "ref": self.ref()}
        if kind == "path":
            return {"type": "use", "path": self.path()}
        if kind == "old":
            return {"type": "use", "orchestration": rng.choice((self.path(), self.ref()))}
        if kind == "inline":
            return {"type": "use", "name": "i", "inline": json.dumps(self.document(depth + 1))}
        inner = [self.effect(depth + 1)]
        return rng.choice(
            (
                {"type": "dynamic", "steps": inner},
                {"type": "if", "if": {"cel": "true"}, "then": [], "else": inner},
                {"type": "loop", "times": 1, "body": inner},
            )
        )


def _placed(value: Any, *, back: list[tuple[str, str]]) -> Any:
    """*value* with each first text of *back* in it as the second."""
    text = json.dumps(value)
    for found, instead in back:
        text = text.replace(json.dumps(found)[1:-1], json.dumps(instead)[1:-1])
    return json.loads(text)


def _case(tree: Tree) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder).resolve() / "tree"
        for name, text in tree.files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8", newline="")
        for name, target in tree.links.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).symlink_to(target)
        runtime = _placed(tree.runtime, back=[("<root>", str(root))])
        # Nothing is found from the folder that a run starts in.
        before = Path.cwd()
        os.chdir(folder)
        try:
            found = [
                _expected(root / name, runtime)
                for name in sorted([*tree.files, *tree.links])
                if Path(name).name[0] in "dl" and (root / name).is_file()
            ]
        finally:
            os.chdir(before)
        back = [(str(root), "<root>"), (str(document_path(_curation_dir())), BUNDLED_ROOT)]
        return {
            "files": tree.files,
            "links": tree.links,
            "runtime": tree.runtime,
            "documents": _placed(found, back=back),
        }


def _expected(path: Path, runtime: dict[str, Any]) -> dict[str, Any]:
    orch = load_orch(path)
    approval = approval_for(path, orch, runtime=runtime)
    needs = required_capabilities(orch, root_path=path, runtime=runtime, of_library=True)
    entries = ref_child_requirements(orch, root_path=path, runtime=runtime)
    return {
        "path": str(path),
        "digest": approval.digest,
        "as_root": approval.as_root,
        "files": dict(sorted(approval.files.items())),
        "needs": sorted(needs),
        "entries": [[each.label, each.digest, sorted(each.required)] for each in entries],
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--seed", type=int, default=SEED)
    parser.add_argument("--cases", type=int, default=CASES)
    parser.add_argument("--out", type=Path, default=OUTPUT)
    args = parser.parse_args()
    rng = random.Random(args.seed)
    cases = [json.dumps(_case(Tree(rng)), sort_keys=True) for _ in range(args.cases)]
    text = "[\n" + ",\n".join(cases) + "\n]\n"
    if args.check:
        if not args.out.exists() or args.out.read_text(encoding="utf-8") != text:
            print(f"{args.out} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    args.out.write_text(text, encoding="utf-8")
    print(f"wrote {args.out} ({len(cases)} cases)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
