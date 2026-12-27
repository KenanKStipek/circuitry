#!/usr/bin/env python3
"""Write a GitHub release's notes from ``CHANGELOG.md``.

    python scripts/release-notes.py 0.2.0

Prints the version's section of the changelog, how to install the release, and
what its previews are. GitHub takes at most 125,000 characters: when the section
doesn't fit, the notes have what it says ahead of its first ``### `` heading and
a link to the rest. ``release.yml`` runs this for every tag before anything is
published, so a tag without a changelog section stops there.

Standard library only, as the other release scripts.
"""

from __future__ import annotations

import argparse
import os
import sys
from collections.abc import Sequence
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

#: GitHub's own limit for a release's body.
GITHUB_LIMIT = 125_000

DEFAULT_REPOSITORY = "KenanKStipek/circuitry"

INSTALL = """\
## Install

`cof`, for Python 3.10 or newer, with [pipx](https://pipx.pypa.io):

```bash
pipx install {files}/circuitry_cof-{version}-py3-none-any.whl
```

`osi` and `electricity` are single binaries for macOS (Apple silicon) and Linux (x86_64 and arm64), and `electricity` \
also for Macs with an Intel processor and for Windows (x86_64 and arm64). For `osi` on a Mac:

```bash
curl -L {files}/osi-{cargo_version}-aarch64-apple-darwin.tar.gz | tar xz
./osi-{cargo_version}-aarch64-apple-darwin/osi --version
```

For `electricity` on Windows, in PowerShell:

```powershell
& ([scriptblock]::Create((irm {raw}/scripts/install.ps1))) -Version {version}
```

Circuitry Studio, the desktop app, has packages for macOS, Windows and Linux, and brings `electricity` along: \
[how to install it]({tree}/docs/studio.md).

Each archive and package has a `.sha256` file beside it. electricity also has a container image, \
`ghcr.io/{owner}/electricity:{cargo_version}`.

**Previews:** [electricity]({tree}/electricity/README.md) runs many orchestrations and refuses, with a clear message, \
what it doesn't support yet. [osi]({tree}/oscilloscope/README.md) watches and launches a run on either engine. \
[Circuitry Studio]({tree}/studio/README.md) is a desktop app for the same documents.
"""


def changelog_section(changelog: str, version: str) -> str | None:
    """What stands under ``## [<version>]``, up to the next version."""
    lines = changelog.splitlines()
    start = next((n for n, line in enumerate(lines) if line.startswith(f"## [{version}]")), None)
    if start is None:
        return None
    end = next(
        (n for n in range(start + 1, len(lines)) if lines[n].startswith("## [")),
        len(lines),
    )
    # The link definitions at the end of the file belong to no version.
    section = [line for line in lines[start + 1 : end] if not line.startswith("[")]
    return "\n".join(section).strip()


def cargo_version(version: str) -> str:
    """``0.2.0rc1`` as Cargo spells it, ``0.2.0-rc.1``."""
    release, rc, number = version.partition("rc")
    return f"{release}-rc.{number}" if rc else version


def release_notes(changelog: str, version: str, repository: str = DEFAULT_REPOSITORY) -> str:
    """The notes of ``version``; raises ``ValueError`` when it has no section."""
    section = changelog_section(changelog, version)
    if not section:
        raise ValueError(f"CHANGELOG.md has no section for {version}")
    url = f"https://github.com/{repository}"
    tree = f"{url}/blob/v{version}"
    install = INSTALL.format(
        version=version,
        cargo_version=cargo_version(version),
        files=f"{url}/releases/download/v{version}",
        owner=repository.partition("/")[0].lower(),
        tree=tree,
        raw=f"https://raw.githubusercontent.com/{repository}/v{version}",
    )
    notes = f"{section}\n\n{install}"
    if len(notes) <= GITHUB_LIMIT:
        return notes
    opening = section.partition("### ")[0].strip()
    if not opening:
        raise ValueError(
            f"{version}'s section is {len(section):,} characters, over GitHub's limit, "
            "and says nothing ahead of its first heading to use instead"
        )
    rest = f"Every change is in the [changelog]({tree}/CHANGELOG.md)."
    notes = f"{opening}\n\n{rest}\n\n{install}"
    if len(notes) > GITHUB_LIMIT:
        raise ValueError(f"what {version}'s section opens with is over GitHub's limit")
    return notes


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("version", help="the version as pyproject.toml has it, without a v")
    parser.add_argument("--changelog", type=Path, default=REPO_ROOT / "CHANGELOG.md")
    parser.add_argument(
        "--repository",
        default=os.environ.get("GITHUB_REPOSITORY") or DEFAULT_REPOSITORY,
        help="owner/name on GitHub",
    )
    args = parser.parse_args(argv)
    try:
        notes = release_notes(
            args.changelog.read_text(encoding="utf-8"), args.version, args.repository
        )
    except ValueError as exc:
        print(f"release-notes: {exc}", file=sys.stderr)
        return 1
    print(notes, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
