# electricity

electricity is a Rust runner for Circuitry orchestrations: a CLI binary and an
embeddable library crate that compile a Circuitry document and `config.json`
to an internal bytecode and execute it, producing the same final state as
`cof run`. `cof` (the Python package in this repository) stays the authoring
tool — schema checking, linting, the wizard, document generation; electricity
is the production runner.

**This is a preview.** `electricity run <orchestration.yml>` aims at the same
final state, `--live-state` and `--events` output as `cof run`, for a growing
subset of the language:

- **CLI and config.** `electricity run` takes `cof run`'s own option names
  (`-e`, `--config`, `--out`, `--live-state`, `--events`,
  `--allow-capabilities`, `--adapter`, `--label`, `--quiet`), with the same
  config discovery as `cof run` when `--config` is omitted
  (`CIRCUITRY_CONFIG`, a trusted project config in the working directory,
  the global config). The legacy `electricity <config.json>
  <orchestration.yml>` form (config always explicit) keeps working as an
  alias. `--dump-ir` prints the compiled IR as unstable debugging JSON, and
  `electricity --help` lists every option.
- **Effects and tools.** `tool`, `dynamic`, `if`, `loop`, `use`, `yield`,
  `prompt` and `reflector` effects and `finally:` blocks run, with the
  following <!-- doc-counts:start electricity-tool-count -->36<!-- doc-counts:end electricity-tool-count --> tool providers: <!-- doc-counts:start electricity-tool-list -->`7z`, `agent`, `awk`, `cel`, `clock`, `diff_patch`, `docker`, `env_vars`, `exiftool`, `ffmpeg`, `fs`, `gh`, `git`, `gpg`, `hash`, `http`, `imagemagick`, `json`, `kubectl`, `linter`, `mediainfo`, `ocr`, `pandoc`, `pdf_render`, `ping`, `pytest`, `regex`, `ripgrep`, `sed`, `service`, `shell`, `systemone`, `traceroute`, `uuid`, `validate_yaml` and `yt_dlp`<!-- doc-counts:end electricity-tool-list -->.
  [What electricity can't run yet](#what-electricity-cant-run-yet), below,
  refuses anything else with a preview message pointing at `cof run`, before
  any state is written.
- **Library documents.** `use: {ref: ...}` finds what is on your computer
  already, in the order of `runtime.library.sources`: the library that comes
  with Circuitry (it is inside the binary), a folder of yours, and a GitHub
  repository that `cof library refresh` has fetched. electricity never
  downloads: a repository that was never fetched is refused, with the command
  to type. A document that can do more than answer needs your yes, as with
  `cof`, and a yes from `cof trust` holds for both.
  `electricity run` itself still takes a path, not a library name.
- **Secrets and `save_to`.** `runtime.secrets.<name>` (the Keychain, a
  command or an environment variable) and a document's own
  `{secret: <name>}` resolve at dispatch, in an `http` effect's
  `params.headers` or a subprocess tool's host `env`, the same way as
  `cof run` -- only a document run by path may name one, and the value
  never reaches state, events, logs or an error; an echo of it is replaced
  with `[secret:<name>]`. `http`'s own `save_to` writes a 2xx body to a
  file as raw bytes, with `within`, `overwrite` and `max_bytes`.
- **Templates.** A top-level `prompts:` map and `{{> name}}` composition
  run too, in every field that reaches them (a tool's
  `prompt`/`params`/`params_json`, a `use`'s `inputs`/`inline`, a `yield`'s
  `template`, a `prompt`'s own `template`/`messages`).
- **Adapters.** A `prompt` effect runs for real against a document's own
  top-level `adapter:`/a prompt's own `provider:` (native Ollama, the
  OpenAI-compatible family, `openai`, `anthropic`, `replicate`, `watsonx`,
  `cyberdiner`, `claude_code`, `pi`, and the `scripted` adapter, or the
  config's own `default_adapter` when a prompt names none), with its
  preflight check run for real too -- `litellm` is the only Circuitry-known
  adapter name with no electricity builder, and stays refused permanently
  (it embeds the Python `litellm` package, which electricity neither embeds
  nor reimplements), as does a `reflector`'s own generated plan naming it.
  Model-mode and decision-mode `if`/`while` conditions and model-mode `expect:`
  run too.
- **Live progress.** While `shell`, `ffmpeg` or a command tool (`git`,
  `ripgrep`, `awk`, `gh` and the rest) is running, its node carries a `meta.live` snapshot of its output so
  far (the last 20 lines of each of stdout/stderr, at most 4 KiB each,
  published at most once a second) -- removed again once the step
  finishes, so the final state is unaffected. An `agent` effect's
  `meta.live` is its own richer summary (turns, tool calls, tokens, the
  current tool, ...) instead, matching `cof run`'s own shape for the same
  tool.
- **Profiles and complexity.** `--profile <path>` loads a profile
  (adapter/model/inputs/persistence overrides, routing pins and provider
  denials) from an explicit path -- no name discovery. `runtime.complexity`
  scoring, model routing and decomposition (splitting an over-threshold
  prompt into chunks, planned and executed as its own isolated child run)
  all run too, writing `meta.complexity`/`meta.decomposition` the same way
  `cof run` does -- including the size trigger (a prompt's rendered input
  over its own token budget, sliced deterministically into whole-unit
  parts and run the same way).
- **Resuming a run.** `--state <path>`/`-s` resumes a run from a saved
  state file (every top-level key, not just `input`) the same way
  `cof run --state` does; combined with `--resume`, a named effect whose
  saved node already finished without error is skipped and reused -- a
  named loop resumes at its first unfinished pass, a named `if` continues
  inside the branch its saved node took when its condition selects that
  branch again, a `use` with `runtime.state.record_children` continues
  inside its child when the saved record's own digest and inputs still
  match, and `finally:` always reruns. A document that changed since the
  saved run is refused unless `--force`. A state file either engine wrote
  resumes on the other.
- **`--resume last`** resolves through the same `--last` stash both
  `cof run --last` and `electricity run --last` share
  (`~/.config/circuitry/last-run.json`): the prior run's own `--out`, with
  the same checks and messages on either engine (no previous run, an
  unreadable stash, a different orchestration, no `--out`, a gone `--out`
  file). A stash carrying a setting electricity's own CLI has no flag for
  (a run-library's own `service_profile`/`remote_library_source`, or any
  of `--dry-run`/`--skip-preflight`/`--model`/`--profile-from-state`/
  `--scoring`/`--routing`/`--decompose`/`--split`/`--decompose-out`)
  refuses plain `--last` outright, naming the setting, rather than
  replaying a run missing it; `cof run --last` still replays that stash in
  full. `--resume <run-id>` (cof's own persistence-backed mode) is still
  not supported -- only `--state <file>`/`--resume last`; a `--resume` with
  neither is refused the same way cof's own safety checks refuse it
  (before anything runs, writing no state, exit 1).
- **Checking.** A document and its literal `use` children are checked
  before the run starts; an inline or templated `use` child is checked
  when it is loaded.
- **Versioning.** electricity shares the Python package's version and
  release tags. Each [release](https://github.com/KenanKStipek/circuitry/releases)
  has its binaries for macOS (Apple silicon) and Linux (x86_64 and arm64)
  beside the Python wheel, marked as a preview, and the container image is
  `ghcr.io/kenankstipek/electricity:<version>`. Progress is tracked in
  issue #358.

## What electricity can't run yet

- **Tool providers.** electricity builds <!-- doc-counts:start electricity-tool-count -->36<!-- doc-counts:end electricity-tool-count --> of Circuitry's <!-- doc-counts:start tool-plugin-count -->77<!-- doc-counts:end tool-plugin-count --> tool plugins
  (the list above). A document, or one that it uses, naming any of the
  other <!-- doc-counts:start electricity-unsupported-count -->41<!-- doc-counts:end electricity-unsupported-count --> is
  refused before the run starts; a plan compiled
  mid-run that names one (an inline `use`, a reflector plan or a
  decomposition plan) stops the run there instead, and `on_error` never
  absorbs it. A name that isn't one of Circuitry's plugins at all fails
  the way `cof run` does, with its `Unknown plugin` error. `mcp`,
  `surrealdb` and `email_smtp` are not built yet; the external plugin
  bridge, which brings `python_eval` and the rest, isn't either.
- **Text encodings.** In `fs` and `hash`, any encoding other than UTF-8,
  ASCII or Latin-1 fails the effect with the preview message.
- **Adapters.** `litellm` is refused for good (above). `host_claude`
  can't be built from config on either engine.
- **Persistence.** `runtime.persistence` is refused. `electricity run`
  already has the file-based resume paths (`--state <path>`/`-s`,
  `--resume <mode>`, `--force` and `--last`, #727 and #760); a
  `runtime.persistence` backend (SQL, SurrealDB) isn't built yet. `cof
  run --resume <run-id>` (looked up via a `runtime.persistence` backend)
  still isn't supported -- `--resume` always needs `--state <file>` or
  `--resume last`.
- **Runtime plugins** are refused: the `plugins:` list (the SQL,
  SurrealDB and JSONL observability plugins, and OpenTelemetry).
- **CLI.** `electricity run <doc>` accepts cof's own `-e`, `--config`/`-c`,
  `--out`/`-o`, `--live-state`, `--events`, `--allow-capabilities`,
  `--adapter`, `--label` and `--quiet` -- the same names, meaning and config discovery.
  `--state`/`-s`, `--resume`, `--force` and `--last` are accepted too
  (#727, #760, with the one narrowing above). Every other `cof run`
  option is engine-specific, not yet accepted: `--profile` (name,
  not a path) and `--profile-from-state`; `--print`, `--dry-run`,
  `--validate-only`, `--json`, `--verbose`/`-v`, `--tail`,
  `--skip-preflight`; `--model`, `--explain-routing`, `--decompose-out`,
  and the four complexity switches `--scoring`/`--routing`/`--decompose`/
  `--split` (each with its own `--no-...` form). `.toon` documents are
  refused. Windows isn't supported.
- **The bundled orchestrations.** 26 of the 28 that come with Circuitry use
  only what electricity has. `recipes/comic_strip` needs `comfyui`, and
  `learn/surrealdb_roundtrip` needs `surrealdb`.
- **Library sources.** Fetching a repository (`cof library refresh`), listing
  what the sources have (`cof list`) and giving consent (`cof trust`) stay
  with `cof`.
- **Known gaps, tracked:** schema error wording and order (#528); rare
  JSON Schema shapes (#507); a reflector plan containing a date (#512).

`electricity man [run]` shows electricity(1)/electricity-run(1) through `man` on a
terminal, or prints its roff when piped or given `--roff` -- it works even where
`MANPATH` doesn't reach the release archive's own `man/man1/`.

## Build and test

From the repository root:

```bash
cd electricity
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```

`cargo build --release -p electricity-cli` produces the `electricity` binary
at `target/release/electricity`.

Every folder under `crates/` is a workspace member (`members = ["crates/*"]`): a new
crate needs no edit to the member list, and a stray folder there without a
`Cargo.toml` breaks every cargo command.

Generators in `scripts/generate_*.py` write checked-in files from Circuitry's
own Python code: copies of its schemas, and expected outputs from its real
loaders, renderers and evaluators. Each one supports `--check`. CI runs all of
them (`pip install -e . -c electricity/scripts/generator-constraints.txt` from
the repository root first, with Python 3.11, then
`python3 scripts/generate_<name>.py --check` from `electricity/`) in
`.github/workflows/electricity-generated.yml`, for any change to Circuitry's
Python package as well as to `electricity/`, because a change on either side
can make a committed file stale. When one is stale, run that generator
without `--check` and commit the result; the Rust tests then replay it.

## Read more

- [`DESIGN.md`](DESIGN.md) — the full design: architecture, the Value model,
  the bytecode and VM, tools and adapters, the conformance suite, milestones.
- [`docs/inspect.md`](docs/inspect.md) — `inspect`, for a program that shows
  a document: its steps, inputs, problems and what electricity can't run, with
  their places in the text
- [`docs/spec/runtime-semantics.md`](docs/spec/runtime-semantics.md) — the
  behavioural specification electricity implements.
- [`docs/spec/tools-adapters-plugins.md`](docs/spec/tools-adapters-plugins.md)
  — the tool, adapter, and plugin protocol specification.
- [`docs/research/rust-ecosystem.md`](docs/research/rust-ecosystem.md) — the
  crate survey behind the dependency choices in `DESIGN.md`.
