# Circuitry — Agent Briefing

## What it is
Cybernetic orchestration framework (Python). Core library in `src/`, tests in
`tests/`, bundled orchestration curation in `src/circuitry/curation/`, docs in
`docs/`. `electricity/` is a preview Rust runner for the same orchestrations
(its own Cargo workspace; see `electricity/README.md` and `electricity/DESIGN.md`).
`oscilloscope/` is `osi`, a preview terminal UI that watches an orchestration
run on either engine (its own Cargo workspace; see `oscilloscope/README.md`
and `oscilloscope/DESIGN.md`).

## Minimum verification for any change
```
pip install -e ".[tools]" -c electricity/scripts/generator-constraints.txt && pip install -r requirements-dev.txt
pytest -q -n auto -m 'not integration'
ruff check .
mypy src
bash scripts/smoke-curation.sh
python scripts/sync-bundled-docs.py --check
python scripts/sync-doc-counts.py --check
python scripts/generate-guidebook-appendices.py --check
python scripts/generate-tool-params.py --check
python scripts/generate-conformance-cases.py --check
python scripts/generate-man-pages.py --check
for g in electricity/scripts/generate_*.py; do python "$g" --check || echo "STALE: $g"; done
```
CI is `.github/workflows/quality.yml` (pytest for Python 3.10–3.13, each in three
parts, `pytest --part 1/3`; ruff, mypy, smoke). A PR is shippable when every check is green. A draft PR runs only the
quick jobs (ruff, mypy, smoke, the generated-files check); the pytest matrix,
the man-page check, the Rust workflows and the integration workflows run once
it is marked ready, and on every push after that.

The last line checks the files `electricity/` copies from, or generates with,
Circuitry's own code (its schemas, and expected outputs from its own loaders,
renderers and evaluators). A change to that code can make one stale even when
nothing under `electricity/` changed; CI checks it in
`.github/workflows/electricity-generated.yml`. Run it with Python 3.11 and the
library versions in `electricity/scripts/generator-constraints.txt`, as CI
does: some outputs depend on them (Python's Unicode database, for one). Run a
stale generator without `--check` and commit the result; if electricity's Rust
tests then fail, the change altered behaviour electricity reproduces, so say
so in the PR.

What a tool takes is in one place: `PARAMS` in its own module
(`src/circuitry/plugins/tool_params.py` says how). Change it together with the
tool's code, then run `python scripts/generate-tool-params.py`, which writes the
tables in the docs and `src/circuitry/schema/tool-params.json` from it.
`tests/plugins/test_tool_params.py` runs every tool against its table.
What a recorder (`runtime.record_to`) takes is in one table,
`src/circuitry/recorders/kinds.py`; the same script writes `docs/recorders.md` and
`src/circuitry/schema/recorders.json` from it, and `tests/recorders/test_kinds.py`
runs every recorder against it.

Install from `requirements-dev.txt` before running any of the above — don't
trust a `ruff`/`mypy` already on `PATH`. Tool versions are pinned there
specifically so "green locally" means "green in CI"; a stray unpinned
install can pass or fail on findings CI won't reproduce.

To bump one of `requirements-dev.txt`'s own pins: change the version there,
reinstall (`pip install -e ".[tools]" -c electricity/scripts/generator-constraints.txt && pip install -r requirements-dev.txt`),
and run the gate above. `requirements-dev.txt` pins the dev *tools*
(pytest, mypy, ruff, textual, mongomock, notion-client, opentelemetry-*) — never the
reference libraries the conformance suite and electricity's generated-files
job compare `cof`'s behaviour against (jsonschema, PyYAML, chevron,
cel-python, and the libraries underneath them), which are
`electricity/scripts/generator-constraints.txt`'s own job: every workflow job
that installs Circuitry itself (`quality.yml`, `release.yml`,
`electricity-generated.yml`, `oscilloscope.yml`, `studio.yml` and the Postgres
and SurrealDB integration workflows) installs with `-c electricity/scripts/generator-constraints.txt`, and
`pyproject.toml`'s own dependency ranges are narrowed to the same pins'
minor versions (`tests/test_reference_library_pins.py`), so a plain `pip
install circuitry-cof` can't resolve a library version CI's suite never ran
against. CPython 3.11 is the reference interpreter for anything Unicode- or
exception-dependent (`tests/conformance/README.md`); the pytest matrix
keeps 3.10–3.13 to catch a behaviour change in cof's own code, not to
re-pin the reference.

The suite is hermetic to your machine's `~/.config/circuitry/config.json` —
an autouse fixture in `tests/conftest.py` redirects global-config discovery
to a per-test temp dir, so a real global config (e.g. a restrictive
`enabled_adapters` allowlist) can't change test outcomes. A test that
intentionally exercises config discovery tiers opts out with
`@pytest.mark.real_config_discovery` and constructs its own layering
explicitly.

No test can reach a live, metered third-party API by accident. Ordinary
integration tests (local/offline-reachable backends — Ollama, SurrealDB, a
test Postgres, ...) stay gated behind `CIRCUITRY_RUN_INTEGRATION=1` plus
`-m integration` as before. `tests/integration/test_cyberdiner_live.py`
(the only tests that spend a real request against a live production service)
need a further, distinct `CIRCUITRY_LIVE_TESTS=1` — credentials
(`CYBERDINER_TOKEN`/`CYBERDINER_EXPO_URL`) being present in the environment
is deliberately never enough on its own to run them (#266). Never set
`CIRCUITRY_LIVE_TESTS` for a routine test run.

## Rust (`electricity/`)
Any change under `electricity/` additionally needs, run from `electricity/`:
```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```
Use the installed stable toolchain as-is — never `cargo install`, `rustup
target add/toolchain install`, or any other global install; cross-compiles
(musl targets, other OSes) are verified in CI only (`.github/workflows/electricity.yml`).
The workspace `version` in `electricity/Cargo.toml` must always equal
`pyproject.toml`'s (checked by a Python test and by the release workflow's tag
check); bump both together. Build output stays in `electricity/target/`
(gitignored). A test that runs the `electricity` binary gets a temporary HOME
and the credential variables removed, exactly like `cof` subprocesses.

## Rust (`oscilloscope/`)
`oscilloscope/` is `osi`'s own Cargo workspace (preview, milestone O-0; see
`oscilloscope/DESIGN.md`). It depends on `electricity`'s `electricity-compiler`
and `electricity-bytecode` crates by path, so a change to either can break it.
Any change under `oscilloscope/`, or under `electricity/crates/`, additionally
needs, run from `oscilloscope/`:
```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```
Same toolchain rule as electricity's: use the installed stable toolchain as-is,
never a global install; cross-compiles are verified in CI only
(`.github/workflows/oscilloscope.yml`). The workspace `version` in
`oscilloscope/Cargo.toml` must always equal `pyproject.toml`'s, the same rc
mapping as electricity's (checked by the same Python test and the release
workflow's tag check); bump all three together. Build output stays in
`oscilloscope/target/` (gitignored).

## Studio (`studio/`)
`studio/` is Circuitry Studio, a desktop app (its own Cargo workspace, and a
page in `studio/app`); `studio/app/README.md` says how it is put together. Any
change under `studio/` additionally needs, from `studio/app`:
```
pnpm install --frozen-lockfile
pnpm verify
pnpm test:browser   # once: pnpm exec playwright install chromium webkit
```
and then, from `studio/` (the app holds the built page, so that comes first):
```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
The tests that start a run need an electricity, and do nothing without it:
`STUDIO_TEST_ELECTRICITY=<its path>`. The studio builds on `oscilloscope-core`
and `electricity/crates/`, so a change there needs the studio's Rust tests too.
The page's types for the app (`src/core/bindings.ts`), and its recorded themes,
documents and runs (`src/core/recorded-*.json`), are written by the Rust tests:
`UPDATE_BINDINGS=1 UPDATE_RECORDED=1 cargo test --workspace`. A change to a
bundled document in `src/circuitry/curation` makes the recorded documents stale
too, and the drawing's snapshots with them (`pnpm exec vitest run -u`, from
`studio/app`). The workspace
`version` in `studio/Cargo.toml` must always equal `pyproject.toml`'s, like the
other two; bump all four together.

## Changelog — write a fragment, never edit `CHANGELOG.md`
Every change ships its release note as a **new file**, `changelog.d/<issue-or-pr>.<type>.md`
(`type` ∈ added / changed / deprecated / removed / fixed / security), containing
just the entry's markdown bullet. New file per PR = parallel PRs never conflict.

- Do **not** touch `CHANGELOG.md`'s `## [Unreleased]` section — CI rejects it.
  It is compiled from fragments at release time by `python scripts/build-changelog.py`.
- Nothing to announce (pure refactor, CI-only)? Add the `no-changelog` label or
  put `[skip-changelog]` in the PR title.
- Check your work locally: `python scripts/build-changelog.py --check` (validates
  fragments) and `--dry-run` (prints the compiled section).
- Same conflict logic for other shared lists: append new `docs/index.md` links at
  the **END** of their section, never mid-list.

See `changelog.d/README.md`.

## Agent workflow
Work is managed via GitHub issues and done in local agent sessions (Pi).
There is no GitHub-hosted agent loop: nothing on GitHub picks up issues, answers
`@claude`, or reviews PRs. Its workflows (`dispatch`, `claude`, `finalize` and
`claude-code-review`) were removed and remain in the git history. `accept.yml`
(a `/accept` comment or the `accepted` label merges a green PR) and `rollup.yml`
still run.

Labels:
- `ready-for-review` — the issue's PR is done; the owner's turn
- `needs-human` — blocked on a decision; stop and ask
- `blocked` / `hold` — do not work the issue at all

Strip these when an issue closes. `agent-ready`, `working`, `needs-plan` and
`in-loop` belonged to the GitHub loop and no longer trigger anything.

## Pull request protocol — open the PR FIRST, not last
Runs can die at any moment; a pushed branch with no PR is invisible work.
1. Push the first meaningful commit early, then immediately
   `gh pr create --draft` with `Closes #<n>`, one line of scope, and a
   `**WIP — run in progress**` marker in the body.
2. Keep committing and pushing small increments so partial progress survives.
3. On completion, finalize with `gh pr edit` (full summary, acceptance-criteria
   status, test plan, deviations — remove the WIP marker), then `gh pr ready`,
   which starts the full CI run.
   Comment on the issue and swap its labels in the same breath.
4. If a previous run already opened a PR for this issue, resume that branch —
   never open a duplicate.
Never merge a PR unless the owner has said to. Never force-push. Branch naming: `issue-<number>-<short-slug>`.
