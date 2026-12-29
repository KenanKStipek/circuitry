#!/usr/bin/env python3
"""Make the bundled docs byte-identical to ``docs/``.

``docs/`` is the single source of truth; the copies shipped in the wheel under
``src/circuitry/bundled/docs/`` (the orchestration reference and some of the
pages in ``plugins/``) exist only so the installed package carries them
offline, and must never drift from it (#233). This script is the only thing
allowed to write the bundled copies.

    python scripts/sync-bundled-docs.py           # write the bundled copy
    python scripts/sync-bundled-docs.py --check    # exit 1 if it would change

Standard library only.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

SOURCES = REPO_ROOT / "docs"
BUNDLED = REPO_ROOT / "src" / "circuitry" / "bundled" / "docs"
PAGES = (
    "orchestration-reference.md",
    "plugins/agent.md",
    "plugins/ask.md",
    "plugins/binary-tools.md",
    "plugins/comfyui.md",
    "plugins/ffmpeg.md",
    "plugins/notion.md",
    "plugins/service.md",
    "plugins/systemone.md",
    "plugins/web_search.md",
)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="exit 1 if a bundled copy would change, without writing it",
    )
    args = parser.parse_args()

    stale = []
    for page in PAGES:
        source, copy = SOURCES / page, BUNDLED / page
        if copy.exists() and source.read_bytes() == copy.read_bytes():
            continue
        if args.check:
            stale.append(copy)
            print(
                f"{copy} is out of sync with {source} — run scripts/sync-bundled-docs.py",
                file=sys.stderr,
            )
        else:
            copy.write_bytes(source.read_bytes())
    return 1 if stale else 0


if __name__ == "__main__":
    raise SystemExit(main())
