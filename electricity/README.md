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
  `--allow-capabilities`, `--adapter`, `--model`, `--label`, `--max-time`,
  `--max-tokens`, `--max-cost`, `--quiet`), with the same
  config discovery as `cof run` when `--config` is omitted
  (`CIRCUITRY_CONFIG`, a trusted project config in the working directory,
  the global config). The legacy `electricity <config.json>
  <orchestration.yml>` form (config always explicit) keeps working as an
  alias. `--dump-ir` prints the compiled IR as unstable debugging JSON, and
  `electricity --help` lists every option.
- **Effects and tools.** `tool`, `dynamic`, `if`, `loop`, `use`, `yield`,
  `prompt` and `reflector` effects and `finally:` blocks run, with the
  following <!-- doc-counts:start electricity-tool-count -->37<!-- doc-counts:end electricity-tool-count --> tool providers: <!-- doc-counts:start electricity-tool-list -->`7z`, `agent`, `ask`, `awk`, `cel`, `clock`, `diff_patch`, `docker`, `env_vars`, `exiftool`, `ffmpeg`, `fs`, `gh`, `git`, `gpg`, `hash`, `http`, `imagemagick`, `json`, `kubectl`, `linter`, `mediainfo`, `ocr`, `pandoc`, `pdf_render`, `ping`, `pytest`, `regex`, `ripgrep`, `sed`, `service`, `shell`, `systemone`, `traceroute`, `uuid`, `validate_yaml` and `yt_dlp`<!-- doc-counts:end electricity-tool-list -->.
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
  named loop resumes at its first unfinished pass (with `flow: tree`, it
  keeps each finished pass whose item is the same), a named `if` continues
  inside the branch its saved node took when its condition selects that
  branch again, a `use` continues inside its child when the saved state has
  the child's steps (it was still running, or `runtime.state.record_children`
  is on) and its digest and inputs still match, a `reflector` goes on in the
  plan that it was in, and `finally:` always reruns. A document that changed since the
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
  full. `--resume <run-id>` goes on with a run that has died while a question was open
  ([After a restart](../docs/plugins/ask.md#after-a-restart)). With the id of any other run
  (cof's own persistence-backed mode) it is refused the same way cof's own safety checks
  refuse it (before anything runs, writing no state, exit 1).
- **From a step, and up to a step.** `--from <path>`, `--set
  <path>.value=<value>` and `--until <path>` mean what they do in `cof run`
  ([the reference](../docs/orchestration-reference.md#run-from-a-step)),
  with an earlier run from `--state`, `--resume last` or `--last`. The library has them as
  `electricity::from_step::StepRange`, and `electricity_vm::rewind` says what a run from a
  step would reuse without starting it.
- **A text in place of a document.** `electricity run changed.yml --as issue.yml` runs the
  text of one file as if it stood in the other, as `cof run` does
  ([the reference](../docs/orchestration-reference.md#run-as)). The library takes the
  text itself, `RunRequest::text`, which needn't be in a file.
- **Questions.** `electricity run` takes `--answers <file>` and `--no-ask` for a document's
  [`ask`](../docs/plugins/ask.md) steps, and else a line of stdin for each. After that it asks
  in its terminal and waits, with the same form as `cof run` (and in plain text with
  `CIRCUITRY_FORMS=plain`). `cof answer` answers its questions, too.
  `electricity <config> <document>` has none of it and takes the defaults. For the library
  they are `RunRequest::answers` and `RunRequest::no_ask`: without the second it reads the
  stdin of its process, and shows its questions on that process's terminal.
- **Checking.** A document and its literal `use` children are checked
  before the run starts; an inline or templated `use` child is checked
  when it is loaded.
- **Versioning.** electricity shares the Python package's version and
  release tags. Each [release](https://github.com/KenanKStipek/circuitry/releases)
  has its binaries for macOS (Apple silicon and Intel), Linux (x86_64 and
  arm64) and Windows (x86_64 and arm64) beside the Python wheel, marked as a
  preview. [Circuitry Studio](../docs/studio.md)'s packages bring it along,
  and the container image is
  `ghcr.io/kenankstipek/electricity:<version>`. Progress is tracked in
  issue #358.

## What electricity can't run yet

- **Tool providers.** electricity builds <!-- doc-counts:start electricity-tool-count -->37<!-- doc-counts:end electricity-tool-count --> of Circuitry's <!-- doc-counts:start tool-plugin-count -->79<!-- doc-counts:end tool-plugin-count --> tool plugins
  (the list above). A document, or one that it uses, naming any of the
  other <!-- doc-counts:start electricity-unsupported-count -->42<!-- doc-counts:end electricity-unsupported-count --> is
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
  still isn't supported -- `--resume` needs `--state <file>`, `last`, or the id of a run
  that waits for an answer.
- **Runtime plugins** are refused: the `plugins:` list (the SQL,
  SurrealDB and JSONL observability plugins, and OpenTelemetry).
- **CLI.** `electricity run <doc>` accepts cof's own `-e`, `--config`/`-c`,
  `--out`/`-o`, `--live-state`, `--events`, `--allow-capabilities`,
  `--adapter`, `--model`, `--label`, `--max-time`, `--max-tokens`, `--max-cost` and `--quiet` -- the same names, meaning and config discovery.
  `--state`/`-s`, `--resume`, `--force`, `--last`, `--from`, `--set`,
  `--until`, `--as`, `--answers` and `--no-ask` are accepted too (with the one narrowing above). Every other `cof run`
  option is engine-specific, not yet accepted: `--profile` (name,
  not a path) and `--profile-from-state`; `--print`, `--dry-run`,
  `--validate-only`, `--json`, `--verbose`/`-v`, `--tail`,
  `--skip-preflight`; `--explain-routing`, `--decompose-out`,
  and the four complexity switches `--scoring`/`--routing`/`--decompose`/
  `--split` (each with its own `--no-...` form). `.toon` documents are
  refused.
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

## In a program of your own

The library crate runs a document inside another program: an iPhone app, say,
whose prompts go to the phone's own model. A `Host` has what the program brings
along, and a document names it like anything of Circuitry's, `provider: phone`
here and `provider: score`:

```rust,no_run
use async_trait::async_trait;
use electricity::{CancellationToken, Host, RunRequest, RunResult};
use electricity_tools::{ToolCall, ToolError, ToolPlugin, ToolResult};
use electricity_value::Value;
use electricity_vm::adapter::{
    Adapter, AdapterError, CallContext, CheckResult, GenerateOptions, GenerateResult,
};

struct Phone;

#[async_trait(?Send)]
impl Adapter for Phone {
    fn name(&self) -> &str {
        "phone"
    }
    async fn generate(
        &self,
        _model: &str,
        prompt: &str,
        _options: &GenerateOptions,
        _call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        // Here the program asks its model.
        Ok(GenerateResult::new(format!("You said: {prompt}")))
    }
    async fn check(&self) -> CheckResult {
        CheckResult { ok: true, ..Default::default() }
    }
}

struct Score;

#[async_trait(?Send)]
impl ToolPlugin for Score {
    fn name(&self) -> &str {
        "score"
    }
    async fn execute(&self, _params: Value, _call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        Ok(ToolResult::new(Value::from(42), Value::Dict(Default::default())))
    }
    fn check(&self) -> electricity_tools::CheckResult {
        electricity_tools::CheckResult { ok: true, ..Default::default() }
    }
}

fn run() -> Result<RunResult, Box<dyn std::error::Error>> {
    let host = Host::new()
        .adapter("phone", |_name, _settings| Ok(Box::new(Phone)))?
        .tool(Score)?;
    let request = RunRequest {
        config_path: Some("config.json".into()),
        orchestration_path: "greeting.yml".into(),
        no_ask: true,
        ..RunRequest::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let token = CancellationToken::new();
    Ok(runtime.block_on(electricity::run_orchestration_with(&request, &host, &token)))
}
```

- **A name** is in lower case, and none that Circuitry has. `Host` refuses any
  other, and the same one twice.
- **It counts for this run only.** A run stays on one thread; runs beside each
  other have a thread and a `Host` each.
- **The config** has its say as for any other: `enabled_adapters` and
  `enabled_tools` have to name them where they are set, `runtime.adapters.phone`
  is what the adapter is built with, and an alias can have `adapter: phone`.
  Before the first step, the `check` of each one that the document names is asked.
- **A document from a library** can use the program's models, but never its
  tools: no capability says what such a tool can do, so there is nothing to
  consent to, and `allow_capabilities` doesn't help. The run is refused before it
  begins, or at the step where only the run finds out.
- **A document that is generated in a run** can use a tool of the program where
  the document around it has a step with that tool, or names it in a literal
  `allow_tools`, as with Circuitry's own. The plan of a split prompt has no
  `allow_tools`.
- **A check without a run** knows the names from `CheckOptions::own_names`
  (`InspectOptions` has it too): `host.names().clone()`.

The crates aren't on crates.io: depend on `electricity`, `electricity-tools`,
`electricity-value` and `electricity-vm` by the git tag of a release.

## On Windows

electricity runs on Windows 10 and later. Releases after 0.3.0 have an archive
for it. In PowerShell, this installs the newest release for the machine's
processor into
`%LOCALAPPDATA%\Programs\Circuitry\bin`, after a look at its checksum, and puts
that folder on your `Path`:

```powershell
irm https://raw.githubusercontent.com/kenankstipek/circuitry/main/scripts/install.ps1 | iex
```

A document gives the same values there as elsewhere, with Windows line ends or
with Unix ones. What is different:

- **Programs.** A tool finds a program as Windows does, by `PATH` and `PATHEXT`,
  but never in the working directory: a file that lies beside a document can't
  take the place of a program. `shell` starts one program and is no shell, on any
  system. Its default allowlist (`ls`, `cat`, `head`, `tail`, `wc`, `echo`,
  `pwd`, `date`) has names of Unix programs. Windows has none of them as a
  program (`echo` and `date` are part of `cmd.exe`), so a step with one of them
  works where [Git for Windows](https://gitforwindows.org) or the like is
  installed and its `usr\bin` is on `PATH`; so does `awk`. A document that
  is meant for Windows alone can allow a program of its own, like `powershell`.
- **Batch files.** `cmd.exe` runs a `.bat` or `.cmd`. electricity quotes the
  arguments so that each stays one, and one that it can't quote (with a line
  break) fails the step. What a batch file then does with them is up to the file.
- **`service`** with `shell: true` has `cmd.exe /d /s /c` run its command, where
  a Unix has `/bin/sh -c`. A service ends with the run that started it. `stop`
  ends it at once, whatever `grace_ms` says, and says `SIGKILL`: Windows can't
  ask a program without a window to end.
- **What a step starts** has no console window. When a step is cancelled or over
  its time, all it started ends with it. What a finished step left running ends
  with the run.
- **Stopping a run.** Ctrl+C and Ctrl+Break in its console do what Ctrl+C does
  elsewhere: `finally:` runs, the state is saved, and the exit code is 130. The
  closing of the console counts as a hangup (129), also while a question waits:
  Windows ends every program of a console that closes. A program can stop a run
  that has no console by setting the event `Local\circuitry-stop-<pid>`, with the
  `pid` that `run_start` has in `--events`; set again, it ends the run at once.
  Only the same user can. In Rust that is `electricity_platform::stop::request`.
- **Files.** Settings, consent and logs are where `cof` has them,
  `%USERPROFILE%\.config\circuitry`. Where electricity makes a file readable for
  its owner only on a Unix (mode `0600`), the file is private on Windows because
  it is in the user's profile folder, which other users can't read. One that you
  put elsewhere (`--live-state D:\shared\x.json`) has the rights of that folder.
- **Paths** in a document can have `/` or `\`, and a whole one needs its drive:
  `within: /srv/work` is an error. A path that decides what a document
  may read is compared by the name that Windows itself has for what is there. A
  library's document can't name another computer (`\\server\share`), a device
  (`NUL`, `COM1`), a file's stream (`a.yml:x`), or a name that Windows would read
  as another one (`a.yml.`).
- **Errors** that have a number (`[Errno 2] No such file or directory`), as a
  step that reads a file or connects to a server gives them, have Linux's number
  and words, whatever language Windows is in. Where a message has only the
  system's own words in it, like that of a prompt file that can't be read or a
  download that can't be saved, those are Windows' own.
- **`clock`** gives an error for a `format` directive that Windows doesn't have
  (`%-d`, `%s`), as Python does there.

CI runs the conformance cases on Windows as well. These can't run there; each says
so in its own `case.json` (`windows_skip`):

<!-- windows-skips -->
- `c-ffmpeg-failure`: the command in its message has no quotes, which a path with `\` gets.
- `c-shell-background-survives-normal-exit`: its fake asks by a signal whether a process is there; `windows.rs` tests the same.
- `c1045-command-tool-params`: its command is a shell script, which Windows doesn't start.
- `c1045-command-tools-not-installed`: its path, /nonexistent/mediainfo, names no drive, so it is no absolute path.
- `c1081-missing-tool-every-step-may-fail`: its path, /does/not/exist/awk, names no drive, so it is no absolute path.
- `c1081-missing-tool-two-steps-need-it`: its path, /does/not/exist/awk, names no drive, so it is no absolute path.
- `c772-author-service-shell-by-reference-accepted`: it expects a service to be ended by SIGTERM.
- `c772-reflector-plan-runs-a-command-the-document-allows`: it expects the path that printf has on a Unix.
- `env-vars-get-and-list`: Windows keeps an environment in an order of its own.
- `preflight-adapter-and-tool-joined`: its path, /does/not/exist/awk, names no drive, so it is no absolute path.
- `preflight-tool-binary-not-executable`: its path, /does/not/exist/awk, names no drive, so it is no absolute path.
- `use-ref-needs-consent`: the path in its message has no quotes, which one with `\` gets.
<!-- /windows-skips -->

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
