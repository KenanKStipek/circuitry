# Releasing circuitry-cof

Releases ship as GitHub Releases, and to PyPI as `circuitry-cof` (the import
name is `circuitry`) once that is [turned on](#publishing-to-pypi). The
release process is fully automated by `.github/workflows/release.yml` —
pushing a tag matching `v<major>.<minor>.<patch>` (with optional `rcN`
suffix for pre-releases) triggers the workflow, which runs the test
matrix, builds the wheel + sdist, uploads them to PyPI when that is on, and
creates a GitHub Release with the changelog excerpt.

The same tag also covers `electricity/`, the preview Rust runner in this
repository, and `oscilloscope/`, the preview `osi` TUI: the workflow builds
their release archives (Linux x86_64/aarch64 musl, macOS aarch64, and for
electricity macOS x86_64 and Windows x86_64/aarch64) in
parallel with the Python build, and attaches them to the same GitHub
release, marked as a **preview**. `studio/`, the preview desktop app, follows
them: its packages (`.dmg`, a Windows installer, `.deb`, `.rpm`, `.AppImage`)
hold the electricity that the same run has just built. The container image
(`ghcr.io/kenankstipek/electricity`) is pushed by a dedicated
`publish-image` job only after the Python wheel/sdist and every
electricity and osi archive have built, the gate has passed and the PyPI
upload, when it is on, has succeeded, and the Studio's packages were tried on
their own systems — nothing publishes anywhere (PyPI,
ghcr.io, the GitHub release) unless every artifact built, and a failed PyPI
upload leaves no image behind. osi has no container image.

## Publishing to PyPI

Releases are on GitHub only so far. The `publish-pypi` job is skipped until the
repository variable `PUBLISH_PYPI` is `true`; everything else in the
workflow runs the same either way. To turn it on, **once**:

1. At <https://pypi.org/manage/account/publishing/>, add a pending publisher
   for GitHub. The first upload then creates the project, and no secret is
   ever stored in this repo.

   | Field | Value |
   | --- | --- |
   | PyPI Project Name | `circuitry-cof` |
   | Owner | `KenanKStipek` |
   | Repository name | `circuitry` |
   | Workflow filename | `release.yml` |
   | Environment name | `pypi` |

2. `gh variable set PUBLISH_PYPI --body true`

The GitHub `pypi` environment that `release.yml` names is created by the
first run that publishes; it needs no protection rules. Once the first
release is on PyPI, add its badge next to the CI badge in the root
`README.md`:
`[![PyPI version](https://img.shields.io/pypi/v/circuitry-cof.svg)](https://pypi.org/project/circuitry-cof/)`.

## One-time setup (per repository)

The first push to `ghcr.io/kenankstipek/electricity` created that package as
**private**, GitHub's default. It was made public with 0.2.0 (Package settings
→ Change visibility), so `docker pull` works without authentication, and later
releases need nothing here.

## Cutting a release

The release process is a 4-step ritual:

### 1. Verify CI is green on `main`

```bash
gh run list --branch main --limit 1
# look for the most recent quality.yml run; should be 'success'
```

If quality is red, fix it on `main` before tagging.

### 2. Bump the version

Edit `pyproject.toml`, `electricity/Cargo.toml`, `oscilloscope/Cargo.toml`
**and** `studio/Cargo.toml` — one version covers all four, and the release
workflow's tag check fails if any of them disagree (so does
`tests/test_electricity_version.py`):

```toml
# pyproject.toml
[project]
version = "0.2.0"   # was 0.1.0
```

```toml
# electricity/Cargo.toml
[workspace.package]
version = "0.2.0"   # was 0.1.0
```

```toml
# oscilloscope/Cargo.toml
[workspace.package]
version = "0.2.0"   # was 0.1.0
```

```toml
# studio/Cargo.toml
[workspace.package]
version = "0.2.0"   # was 0.1.0
```

Then refresh `oscilloscope/Cargo.lock` and `studio/Cargo.lock` the same way you would
`electricity/Cargo.lock` — `cargo update --workspace` in each folder,
or just let the next `cargo build`/`cargo test` there rewrite it, since no
dependency version changed, only the workspace's own.

Every `man/man1/*.1` page embeds this version in its own `.TH` line, so
regenerate them now that it's bumped:

```bash
python scripts/generate-man-pages.py
```

`cof`'s own pages come straight from `pyproject.toml`'s version (not the
installed package's — see `scripts/generate-man-pages.py`'s own
`_pyproject_version`), so this is safe even in an editable checkout that
hasn't been reinstalled yet. `electricity`'s/`osi`'s own pages are built
from whichever binary is already at `electricity/target/debug/electricity`/
`oscilloscope/target/debug/osi` (or freshly built if missing) — build both
workspaces first if this is a from-scratch checkout, so their own pages
pick up the version you just bumped too. `python scripts/generate-man-pages.py
--check` confirms every page is current; `pytest`/`cargo test` fail on a
stale one either way.

For a release-candidate tag, the Cargo files spell the version differently
from `pyproject.toml`: it uses PEP 440 (`0.2.0rc1`), but Cargo requires
valid semver, so `electricity/Cargo.toml`, `oscilloscope/Cargo.toml` and
`studio/Cargo.toml` all use `0.2.0-rc.1`. The release workflow's `verify-version` job and
`tests/test_electricity_version.py` both map one form to the other before
comparing — see the "Pre-releases" section below.

Decide the bump per [SemVer](https://semver.org/) — with the alpha
caveat documented in [`docs/stability.md`](docs/stability.md) that 0.x
minor bumps may include breaking changes:

* `MAJOR` — once we hit 1.0, breaking changes to the public API.
* `MINOR` (0.x) — new features OR breaking changes within the alpha
  contract.
* `PATCH` — bug fixes and additions that strictly preserve the public
  API surface.

### 3. Compile the changelog fragments, then cut the version section

Contributors add release notes as fragments under
[`changelog.d/`](changelog.d/README.md) — one new file per PR, so parallel PRs
never conflict on `CHANGELOG.md`. Compile them first:

```bash
python scripts/build-changelog.py --dry-run   # preview the combined section
python scripts/build-changelog.py             # merge into Unreleased, delete the fragments
```

The compiler is deterministic (section order, then filename) and only touches
the `## [Unreleased]` section; released sections are left alone.

Then move `Unreleased` to the new version — rename the heading and add
today's date:

```markdown
## [Unreleased]

### Added

(empty — keep this section here for the next round of work)

## [0.2.0] — 2026-05-09

### Added

- ... (the entries that were under Unreleased)
```

Open the section with a few lines on what the release is about, ahead of its
first `### ` heading. The exact heading format `## [<version>] — <YYYY-MM-DD>`
is what `scripts/release-notes.py` takes the GitHub Release's notes from:

```bash
python scripts/release-notes.py 0.2.0   # what the release will say
```

GitHub takes at most 125,000 characters. A longer section gives way to its
opening and a link to `CHANGELOG.md`.

### 4. Commit, tag, push

```bash
git add pyproject.toml electricity/Cargo.toml electricity/Cargo.lock oscilloscope/Cargo.toml oscilloscope/Cargo.lock studio/Cargo.toml studio/Cargo.lock man/man1 CHANGELOG.md changelog.d   # includes the consumed fragments and the regenerated man pages
git commit -m "release v0.2.0"
git tag v0.2.0
git push origin main
git push origin v0.2.0
```

The workflow then:

1. Runs the test matrix on Python 3.10–3.13.
2. Verifies the tag's commit is on `main` (`git merge-base --is-ancestor`),
   that the tag matches the version in `pyproject.toml`,
   `electricity/Cargo.toml`, `oscilloscope/Cargo.toml` **and**
   `studio/Cargo.toml` (catches forgot-to-bump tags
   before they ship), and that the release notes can be written.
3. Builds wheel + sdist and, in parallel, builds electricity's and osi's
   release archives — the same reusable workflow builds both — and
   validates electricity's container image (without pushing it yet; osi
   has none). Then it builds the Studio's packages with that electricity,
   and installs, starts, uses and removes each of them on its own system
   (`studio/scripts/try-package.py`).
4. Runs the same gate `quality.yml` runs on a fresh checkout and the just-
   built dists: `ruff check .`, `mypy src`, `scripts/smoke-curation.sh`,
   `scripts/sync-bundled-docs.py --check`, `scripts/build-changelog.py
   --check`, and `scripts/check-direct-references.py` on the wheel and
   sdist. Nothing publishes if any of this fails.
5. Once every build and the gate succeed: uploads to PyPI via OIDC trusted
   publishing when `PUBLISH_PYPI` is `true`, then pushes the container image
   to ghcr.io.
6. Creates a GitHub Release with the changelog excerpt, the Python
   artifacts, electricity's and osi's archives and the Studio's packages,
   each with its checksum, all attached.

`cof`'s own man pages install from the Python wheel/sdist into
`share/man/man1` (`man cof` finds them once that prefix's `bin` is on
`PATH`); electricity's and osi's own pages travel inside their release
archives, under `man/man1/`. `scripts/generate-man-pages.py` writes all of
them from `man/man1/*.1` at the repo root — see that script's own
docstring, and `cof man`/`electricity man`/`osi man`, which show the same
pages without any of this installed at all.

Watch progress at:

```bash
gh run watch
```

The test matrix takes most of an hour.

## Dry run

`release.yml` also takes a `workflow_dispatch` trigger with a `dry_run`
input (default `true`). Dispatch it from any branch:

```bash
gh workflow run release.yml --ref <branch>            # dry_run=true
gh workflow run release.yml --ref vX.Y.Z -f dry_run=false  # publishes for real
```

A dry run (`dry_run=true`, the default) runs everything above except the
three publishing steps: the PyPI upload, the image push and the GitHub
Release are all skipped. It's the way to exercise the whole pipeline — the version
checks, every build, and the full gate — before cutting a real tag.
`dry_run=false` on a manual dispatch runs the real publish steps too,
exactly like a tag push — but only when dispatched against an existing
release tag (`--ref vX.Y.Z`); it refuses up front otherwise, since
publishing an untagged commit is never correct. It still runs the
main-ancestor check too, refusing a tag whose commit isn't on `main`.
Prefer tagging; a dispatch only reaches `dry_run=false` on a tag that
already triggered the same publish via the push above, so in practice
there's rarely a reason to.

### TestPyPI dry run

`dry_run=false`, whether from a tag push or a dispatch, runs the real
`publish-pypi` job and uploads to the real `circuitry-cof` project on
PyPI — there's no separate dry-run destination. To rehearse an upload
without touching the real project, add a trusted publisher on
**TestPyPI** (pointed at `https://test.pypi.org/manage/project/circuitry-cof/settings/publishing/`,
with the `pypi` environment name) naming whichever workflow file
actually performs the TestPyPI upload — a separate workflow, or a
repository-variable-gated branch added to this one, publishing to
`https://test.pypi.org/legacy/` instead. Setting up a TestPyPI trusted
publisher is a one-time step for a maintainer with access to the TestPyPI
project settings; a contributor's PR can't add it.

## Pre-releases

Use an `rcN` suffix for release candidates:

```bash
git tag v0.2.0rc1
git push origin v0.2.0rc1
```

Bump `pyproject.toml` to `0.2.0rc1`, and `electricity/Cargo.toml`,
`oscilloscope/Cargo.toml` and `studio/Cargo.toml` to `0.2.0-rc.1` (see step 2 above) — the tag
itself always matches `pyproject.toml`'s spelling.

The workflow marks these as `--prerelease` on GitHub. PyPI accepts the
release but `pip install circuitry-cof` won't pick it up by default
(consumers need `pip install --pre`).

The Studio's `.deb` of a release candidate counts as newer than the release's:
Tauri writes the version as it is, and `dpkg` sorts `0.2.0-rc.1` after `0.2.0`.
Whoever installed the candidate removes it first (`sudo apt remove
circuitry-studio`), or lets `apt` go back with `--allow-downgrades`. The `.rpm`
has `0.2.0~rc.1` and is updated like any other.

## Yanking a bad release

If a published version has a critical issue, **yank** it on PyPI
(`pypi.org/manage/project/circuitry-cof/release/<version>/`) rather
than re-tagging the same version (PyPI rejects re-uploads).

Cut a `PATCH` bump for the fix. Yanking keeps users who already
installed the bad version working, but blocks fresh `pip install`
from selecting it.

## Local pre-flight (optional)

To smoke-test the build before tagging:

```bash
python -m pip install --upgrade build twine
python -m build
python -m twine check dist/*
ls -la dist/   # circuitry_cof-<version>.tar.gz + .whl
```

## Files involved

| File | Purpose |
| --- | --- |
| `.github/workflows/release.yml` | The automation |
| `.github/workflows/quality.yml` | Test / lint / typecheck on every push and PR |
| `.github/workflows/electricity.yml` | electricity's own fmt/clippy/test/MSRV CI, plus the release build without publishing |
| `.github/workflows/oscilloscope.yml` | osi's own fmt/clippy/test/MSRV CI, plus the release build without publishing |
| `.github/workflows/studio.yml` | the Studio's page and app, built, tested and started on macOS, Windows and Linux; nothing is published |
| `.github/workflows/rust-release-build.yml` | Reusable workflow: a Rust workspace's release archives, and electricity's container image (`inputs.build-image`) |
| `.github/workflows/studio-release-build.yml` | Reusable workflow: the Studio's packages, built and tried on macOS, Windows and Linux |
| `.github/workflows/studio-packages.yml` | the same without publishing, for a change of what the packages are made of, or by hand (`gh workflow run studio-packages.yml --ref main`) |
| `studio/app/src-tauri/tauri.packages.conf.json` | what is in the packages |
| `pyproject.toml` | Python version source of truth |
| `electricity/Cargo.toml` | electricity's version (`[workspace.package]`), kept equal to `pyproject.toml`'s |
| `oscilloscope/Cargo.toml` | osi's version (`[workspace.package]`), kept equal to `pyproject.toml`'s |
| `studio/Cargo.toml` | the Studio's version (`[workspace.package]`), kept equal to `pyproject.toml`'s |
| `CHANGELOG.md` | Per-release notes; the workflow extracts from here |
| `changelog.d/` | Per-PR changelog fragments, compiled into `CHANGELOG.md` at release |
| `scripts/build-changelog.py` | The fragment compiler |
| `scripts/release-notes.py` | A GitHub release's notes, from its changelog section |
| `scripts/check-changelog.py` | CI gate: fragment required, no direct Unreleased edits |
| `scripts/check-direct-references.py` | CI/release gate: fails on a direct-URL dependency in a built wheel or sdist |
| `RELEASING.md` | This document |
