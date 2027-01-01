<!-- Written by scripts/generate-guidebook-appendices.py. Edit it there. -->

# Commands and options

Every command of `cof`, with its options. [Running](15-running.md) shows the ones you need most. `cof <command> --help` prints the same on your screen, and `cof man <command>` opens the manual page.

## `cof run`

Execute an orchestration.

| Option | What it does |
| --- | --- |
| `ORCHESTRATION` | Path to orchestration file, or name of a bundled orchestration. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--state`, `-s` STATE | Optional input state JSON. |
| `--out`, `-o` OUT | Write resulting state JSON to this path. |
| `--pretty` | Pretty-print JSON when writing/printing. |
| `--print` | Print resulting state JSON to stdout. |
| `--dry-run` | Go through the document without asking a model or running a tool. Saves nothing but to an `--out` that is named with it, and is never the last run. |
| `--json` | Machine-readable output only (minimal logs). |
| `--quiet` | Suppress non-essential output. With `--out` and without `--json`, a run that succeeds prints nothing. |
| `--verbose`, `-v` | Show detailed progress; with `--tail` or `--json`, and into a pipe, on stderr. |
| `--live-state` LIVE_STATE | Mirror state atomically to this file while the run goes (at most every 0.5 s, and once more when it ends). For live monitoring. |
| `--events` EVENTS | Write a JSONL stream of effect starts and ends to this file as the run goes (created or truncated up front). Shows what `--live-state` cannot: a running tree branch, use child, or chain leaf. |
| `-e` ENV_VARS | Inline state variable (KEY=VALUE). Repeatable. |
| `--label` LABEL | Literal text for this run's label, shown wherever a run's label appears (e.g. `--events`' run_start, `runtime.last_run.label`). Beats the document's top-level name: template; never rendered. Cleaned the same way either way: whitespace collapsed to one space, control characters and escape sequences dropped, trimmed, and cut at 64 characters; empty after cleaning means no label. `--resume` re-renders the document's name from the same inputs unless this is given. |
| `--tail` | Print only the final effect's value as plain text. Ideal for piping. |
| `--last` | Re-run the most recent orchestration with the same arguments. The options that say how the run is shown and saved count beside it, for this run and the next `--last`: `--out`, `--pretty`, `--print`, `--json`, `--quiet`, `--verbose`, `--tail`, `--live-state`, `--events`, `--explain-routing`, `--decompose-out`, `--label`, `--skip-preflight`. So do `--from` and `--set`, which start from the last run's `--out`, and `--until`. So do `--allow-capabilities` and `--dry-run`, for this run only. A dry run beside it is a look: it writes only to a file that you name beside it, and the next `--last` is the real run again. Any other option is an error, and so is an orchestration. |
| `--resume` RESUME | Resume an interrupted or failed run of the SAME orchestration from its saved state: 'last' (the most recent run's `--out`) or a run-id: of a run that waits for an answer and isn't there any more, or else looked up in the orchestration's configured `runtime.persistence` backend. Effects whose node already finished without error are skipped and reused; the first unfinished or failed one, and everything after it, reruns. A named loop keeps the passes that have finished. Combine with `--state` \<file\> to resume from a specific saved state file directly instead of 'last'/a run-id. |
| `--as` PATH | Run the text of the file as if it stood in the document at this path: relative paths, profiles and names are those of that document. It isn't read or changed, and needn't be there; its folder does. |
| `--from` PATH | Start from this step of an earlier run (e.g. `prime.fix.iter_1.review`): everything before it is reused as recorded, it and what comes after it runs. Needs `--state` \<file\>, `--resume` or `--last`, whose file isn't changed. |
| `--set` PATH.value=VALUE | Give a step of an earlier run this value (or =@FILE, what is in the file). The run goes on after it, or starts at `--from`. Repeatable with `--from`. Needs `--state` \<file\>, `--resume` or `--last`. |
| `--until` PATH | End the run after this step, and after the question that comes right after it. That is a success. `--resume` goes on from there by its own rules, and can run some finished steps again: see 'From a step, and up to a step' in the orchestration reference. |
| `--force` | With `--resume`, `--from` or `--set`, continue even though the orchestration's content changed since the saved run. |
| `--skip-preflight` | Bypass dependency preflight; run even if check()s reported missing deps. |
| `--answers` FILE | Answers to the questions of 'ask' steps, as YAML or JSON: the path of a step and its answer (`prime.approve`: publish). A list has one answer for each time that the question is asked. |
| `--no-ask` | Ask nobody: the questions of 'ask' steps take their defaults. The run doesn't start if one has neither a default nor an answer in `--answers`. |
| `--allow-capabilities` ALLOW_CAPABILITIES | Comma-separated capabilities (shell,python_eval,fs-write,fs-read,network,env,ask) to approve for this run without prompting — a scripted/CI escape hatch for a use: ref: child that needs fresh consent. Not persisted; see `cof trust` to approve a document permanently. |
| `--profile` PROFILE | Named profile to apply (profiles/\<name\>.yml, orchestration-scoped wins over project-level). Precedence: CLI \> profile \> orchestration \> config. |
| `--profile-from-state` PROFILE_FROM_STATE | Reconstruct and apply the profile recorded at `runtime.effective_settings.profile` in this state JSON (e.g. a prior `--out`), instead of discovering profiles/\<name\>.yml by name. Fails if that record was redacted. Mutually exclusive with `--profile`. |
| `--adapter` ADAPTER | Adapter to use for this run. Beats `CIRCUITRY_ADAPTER`, `--profile`, and the orchestration. |
| `--model` MODEL | Model to use for this run. Beats `CIRCUITRY_MODEL`, `--profile`, and the orchestration. |
| `--explain-routing` | Print each prompt effect's complexity score, band, and model choice as it dispatches. Needs `runtime.complexity.scoring.enabled`; prints nothing if scoring is off. Suppressed by `--quiet`/`--json`; with `--tail`, on stderr. |
| `--decompose-out` DECOMPOSE_OUT | Write every triggered decomposition's generated orchestration to this directory, one file per effect (failed plans included, marked as such). Needs `runtime.complexity.decomposition.enabled`; a run that never decomposes writes nothing. |
| `--scoring`, `--no-scoring` | Force `runtime.complexity.scoring` on/off for this run. Beats `--profile` and the orchestration/config; omit to leave it resolved as configured. |
| `--routing`, `--no-routing` | Force `runtime.complexity.routing` on/off for this run. Beats `--profile` and the orchestration/config; `--no-routing` also drops any profile per-effect routing pin, since routing is off for the whole run either way. Requires scoring (from this flag or config) when turned on. |
| `--decompose`, `--no-decompose` | Force `runtime.complexity.decomposition` on/off for this run. Beats `--profile` and the orchestration/config. Requires scoring (from this flag or config) when turned on. |
| `--split`, `--no-split` | Force `runtime.complexity.splitting` on/off for this run. Beats `--profile` and the orchestration/config. Needs no scoring: an effect's `split.budget_tokens` still splits even with this off, and `--no-split` does not stop it either — only an effect's `split.enabled: false` opts it out. |
| `--max-time` MAX_TIME | Stop the run once it has worked this long, as 90s, 30m or 1h30m. The smallest of this, the document's and the config's `runtime.limits` counts; so for `--max-tokens` and `--max-cost`. |
| `--max-tokens` MAX_TOKENS | Stop the run once its models have used this many tokens, sent and received. |
| `--max-cost` MAX_COST | Stop the run once it has cost this many US dollars, as far as its steps report a cost. |

## `cof answer`

Show the questions that wait for a person, and answer one.

| Option | What it does |
| --- | --- |
| `RUN` | The run: its label, the name of its document, or its id or at least the first 4 characters of it. |
| `ANSWER` | The answer to a question, or a JSON object with a value for each field of a form. One that begins with - goes behind --. |
| `--set` NAME=VALUE | The answer to one field of a form. Repeat it for others. |
| `--step` PATH | The step that asks, if several do. Without pass numbers, it is any pass. PATH#2 is one of several questions at one path, as the list has them. |
| `--no-start` | Leave the answer of a paused run beside its question, and don't let the run go on now. |
| `--forget` | Remove a paused run, with its questions and what it has done so far. |
| `--yes` | With `--forget`: don't ask first. |
| `--json` | Output machine-readable JSON only. A paused run doesn't go on then. |

## `cof validate`

Validate an orchestration file against the schema. (alias: check)

| Option | What it does |
| --- | --- |
| `ORCHESTRATION` | Path to orchestration file. |
| `--json` | Output machine-readable JSON only. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--skip-preflight` | Skip dependency-readiness checks; only verify structure / schema. |
| `--as` PATH | Check the text of the file as if it stood in the document at this path, as `cof run --as` runs it. |

## `cof check`

Validate an orchestration file against the schema. (alias of `validate`)

| Option | What it does |
| --- | --- |
| `ORCHESTRATION` | Path to orchestration file. |
| `--json` | Output machine-readable JSON only. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--skip-preflight` | Skip dependency-readiness checks; only verify structure / schema. |
| `--as` PATH | Check the text of the file as if it stood in the document at this path, as `cof run --as` runs it. |

## `cof inspect`

Show orchestration metadata.

| Option | What it does |
| --- | --- |
| `ORCHESTRATION` | Path to orchestration file. |

## `cof list`

List available bundled orchestrations (compiled-in extensions with `--extensions`, an adapter's models with `--models` \<adapter\>).

| Option | What it does |
| --- | --- |
| `--category`, `-C` CATEGORY | Filter by category (agents, learn, patterns, recipes, utilities). |
| `--json` | Output machine-readable JSON only. |
| `--extensions`, `-x` | List the adapters, the tools and the recorders, and whether the config allows each. |
| `--models`, `-M` MODELS | List the models an adapter offers (e.g. `--models` ollama). Same data the TUI's model picker uses. |
| `--source`, `-S` SOURCE | Only list entries from this library source. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |

## `cof info`

Show details for a bundled orchestration, for a tool, or for a recorder.

| Option | What it does |
| --- | --- |
| `NAME` | Name of the orchestration. tool:\<name\> is for a tool, and recorder:\<kind\> for what writes a run down: what it needs, its settings, and an example. |
| `--json` | Output machine-readable JSON only. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--profile` PROFILE | Named profile to layer in when resolving the complexity block, as `cof run --profile` would (see `cof run --help`). |
| `--scoring`, `--no-scoring` | Preview `runtime.complexity.scoring` forced on/off, as `cof run --scoring` would resolve it. |
| `--routing`, `--no-routing` | Preview `runtime.complexity.routing` forced on/off, as `cof run --routing` would resolve it. |
| `--decompose`, `--no-decompose` | Preview `runtime.complexity.decomposition` forced on/off, as `cof run --decompose` would resolve it. |
| `--split`, `--no-split` | Preview `runtime.complexity.splitting` forced on/off, as `cof run --split` would resolve it. |

## `cof eject`

Copy a bundled orchestration to the current directory for editing.

| Option | What it does |
| --- | --- |
| `NAME` | Name of the orchestration to eject. |
| `--out`, `-o` OUT | Output path. Defaults to ./\<name\>.yml, in the category's folder for one that ships with Circuitry. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |

## `cof fetch`

Fetch a shared library orchestration.

| Option | What it does |
| --- | --- |
| `ASSET_ID` | Shared library asset identifier. |
| `--version`, `-V` VERSION | Specific asset version. Defaults to latest. |
| `--out`, `-o` OUT | Output path for fetched orchestration. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--auth-token` AUTH_TOKEN | Shared library auth token (or set `CIRCUITRY_LIBRARY_TOKEN`). |
| `--json` | Machine-readable output only (minimal logs). |

## `cof run-library`

Fetch and run a shared library orchestration.

| Option | What it does |
| --- | --- |
| `ASSET_ID` | Shared library asset identifier. |
| `--version`, `-V` VERSION | Specific asset version. Defaults to latest. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--auth-token` AUTH_TOKEN | Shared library auth token (or set `CIRCUITRY_LIBRARY_TOKEN`). |
| `--service-profile` SERVICE_PROFILE | Apply runtime overrides from `runtime.library.service_profiles.<name>`. |
| `--state`, `-s` STATE | Optional input state JSON. |
| `--out`, `-o` OUT | Write resulting state JSON to this path. |
| `--pretty` | Pretty-print JSON when writing/printing. |
| `--print` | Print resulting state JSON to stdout. |
| `--dry-run` | Go through the document without asking a model or running a tool. Saves nothing but to an `--out` that is named with it, and is never the last run. |
| `--json` | Machine-readable output only (minimal logs). |
| `--quiet` | Suppress non-essential output. With `--out` and without `--json`, a run that succeeds prints nothing. |
| `--verbose`, `-v` | Show detailed progress; with `--tail` or `--json`, and into a pipe, on stderr. |
| `--live-state` LIVE_STATE | Mirror state atomically to this file while the run goes (at most every 0.5 s, and once more when it ends). For live monitoring. |
| `--events` EVENTS | Write a JSONL stream of effect starts and ends to this file as the run goes (created or truncated up front). Shows what `--live-state` cannot: a running tree branch, use child, or chain leaf. |
| `-e` ENV_VARS | Inline state variable (KEY=VALUE). Repeatable. |
| `--tail` | Print only the final effect's value as plain text. Ideal for piping. |
| `--skip-preflight` | Bypass dependency preflight; run even if check()s reported missing deps. |
| `--answers` FILE | Answers to the questions of 'ask' steps, as YAML or JSON: the path of a step and its answer (`prime.approve`: publish). A list has one answer for each time that the question is asked. |
| `--no-ask` | Ask nobody: the questions of 'ask' steps take their defaults. The run doesn't start if one has neither a default nor an answer in `--answers`. |
| `--allow-capabilities` ALLOW_CAPABILITIES | Comma-separated capabilities (shell,python_eval,fs-write,fs-read,network,env,ask) to approve for this run without prompting — a scripted/CI escape hatch. Not persisted; see `cof trust` to approve a document permanently. |
| `--profile` PROFILE | Named profile to apply (profiles/\<name\>.yml, orchestration-scoped wins over project-level). Precedence: CLI \> profile \> orchestration \> config. |
| `--adapter` ADAPTER | Adapter to use for this run. Beats `CIRCUITRY_ADAPTER` and the orchestration. |
| `--model` MODEL | Model to use for this run. Beats `CIRCUITRY_MODEL` and the orchestration. |
| `--explain-routing` | Print each prompt effect's complexity score, band, and model choice as it dispatches. Needs `runtime.complexity.scoring.enabled`; prints nothing if scoring is off. Suppressed by `--quiet`/`--json`; with `--tail`, on stderr. |
| `--scoring`, `--no-scoring` | Force `runtime.complexity.scoring` on/off for this run. Beats `--profile` and the orchestration/config; omit to leave it resolved as configured. |
| `--routing`, `--no-routing` | Force `runtime.complexity.routing` on/off for this run. Beats `--profile` and the orchestration/config; `--no-routing` also drops any profile per-effect routing pin, since routing is off for the whole run either way. Requires scoring (from this flag or config) when turned on. |
| `--decompose`, `--no-decompose` | Force `runtime.complexity.decomposition` on/off for this run. Beats `--profile` and the orchestration/config. Requires scoring (from this flag or config) when turned on. |
| `--split`, `--no-split` | Force `runtime.complexity.splitting` on/off for this run. Beats `--profile` and the orchestration/config. Needs no scoring: an effect's `split.budget_tokens` still splits even with this off, and `--no-split` does not stop it either — only an effect's `split.enabled: false` opts it out. |
| `--max-time` MAX_TIME | Stop the run once it has worked this long, as 90s, 30m or 1h30m. The smallest of this, the document's and the config's `runtime.limits` counts; so for `--max-tokens` and `--max-cost`. |
| `--max-tokens` MAX_TOKENS | Stop the run once its models have used this many tokens, sent and received. |
| `--max-cost` MAX_COST | Stop the run once it has cost this many US dollars, as far as its steps report a cost. |

## `cof library`

Manage library sources (`runtime.library.sources`).

## `cof library refresh`

Fetch remote library sources into the local cache. This is the only command that touches the network for a library source.

| Option | What it does |
| --- | --- |
| `SOURCE` | Source to refresh. Omit to refresh every configured source. |
| `--json` | Output machine-readable JSON only. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |

## `cof gen`

Generate an orchestration from a natural language prompt, single-shot. Runs one turn of `agents/wizard.yml` that drafts without asking, validates the draft and repairs it; a draft that still fails validation exits 1 and writes nothing. For a multi-turn, clarifying-questions build instead, see `cof wizard`.

| Option | What it does |
| --- | --- |
| `NAME` | Name for the generated orchestration (used as filename). |
| `PROMPT` | Natural language description of the orchestration to generate. |
| `--out`, `-o` OUT | Write the generated orchestration here (default: ./\<name\>.\<ext\>). |
| `--live-state` LIVE_STATE | Mirror the generation run's state JSON to this file while it goes. For live monitoring — not the generated orchestration. |
| `--config`, `-c` CONFIG | Path to config JSON. |
| `--verbose`, `-v` | Show detailed progress. |
| `--format`, `-f` OUTPUT_FORMAT | Output format: yaml, json, or toon. \[default: yaml\] |
| `--retries`, `-r` RETRIES | Max retry attempts per prompt on failure. \[default: 3\] |

## `cof wizard`

Build an orchestration by talking to the wizard, headlessly; unlike `cof gen`, it asks clarifying questions.

| Option | What it does |
| --- | --- |
| `--goal`, `-g` GOAL | One-line description of what the orchestration should do. |
| `--name`, `-n` NAME | Name for the result (used for the filename / library slug). Derived from `--goal` if omitted. |
| `--category` CATEGORY | One of: recipes, patterns, utilities, agents, learn. \[default: recipes\] |
| `--reply`, `-r` REPLY | File of scripted replies, one per line, used instead of stdin. |
| `--out`, `-o` OUT | Write the final YAML here (default: stdout). |
| `--library` | Also save into the local library, indexed like a bundled entry. |
| `--max-turns` MAX_TURNS | Stop after this many turns. \[default: 10\] |
| `--config`, `-c` CONFIG | Path to config JSON. |
| `--verbose`, `-v` | Show orchestration execution logs. |

## `cof init`

Initialize a new circuitry project in the current directory.

| Option | What it does |
| --- | --- |
| `--yes`, `-y` | Non-interactive: accept defaults (or `--adapter`/`--adapter-url`/`--model`) without prompting. |
| `--adapter` ADAPTER | Adapter to configure (default: ollama). |
| `--adapter-url` ADAPTER_URL | Adapter base URL (default: http://localhost:11434). |
| `--model` MODEL | Default model (default: llama3.1:8b). |

## `cof doctor`

System diagnostics — check backends, config, and connectivity.

| Option | What it does |
| --- | --- |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--orch` ORCHESTRATION | Optional orchestration file to include in effective settings. |
| `--generate` | Also run a tiny generate call to test the adapter. |

## `cof score`

Preview per-effect complexity scores for an orchestration without running it.

| Option | What it does |
| --- | --- |
| `ORCHESTRATION` | Path to orchestration file. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--profile` PROFILE | Named profile to preview under (profiles/\<name\>.yml). Applies the same model/provider overrides and disabled effects a run would. |
| `--json` | Output machine-readable JSON only. |

## `cof eval`

Count how often an orchestration is right: run the cases of a file several times, with each model, and compare.

| Option | What it does |
| --- | --- |
| `EVALS` | The file with the cases (of:, cases:, ...). |
| `--model`, `-m` ADAPTER/MODEL | A model to try, more than once to compare several. Instead of 'models' of the file. |
| `--repeat` REPEAT | How often each case runs. Instead of 'repeat' of the file, which is 5 without it. |
| `--case` NAME | Only this case. More than once for several. |
| `--at-once` AT_ONCE | How many runs at the same time. Without it 4 if prompts are known to leave this computer, otherwise 1. |
| `--yes`, `-y` | Don't ask before prompts are sent to another computer, or can be. |
| `--out`, `-o` OUT | Write the counts and the answers to this JSON file. |
| `--against` AGAINST | Show what is better or worse than in an earlier `--out`. |
| `--json` | Output machine-readable JSON only. |
| `--max-time` MAX_TIME | Stop all of it after this time, as 90s, 30m or 1h30m. |
| `--max-tokens` MAX_TOKENS | Stop all of it once the models have used this many tokens, sent and received. |
| `--max-cost` MAX_COST | Stop all of it once it has cost this much, in US dollars. |
| `--config`, `-c` CONFIG | Path to config JSON (or use `CIRCUITRY_CONFIG`). |
| `--skip-preflight` | Don't check first whether the adapters and tools are ready. |
| `--allow-capabilities` ALLOW_CAPABILITIES | Comma-separated capabilities to approve for the library documents that it uses. |

## `cof setup`

Interactive setup wizard — detect backends, configure model, and create config.

| Option | What it does |
| --- | --- |
| `--json` | Output detection results as JSON (non-interactive). |

## `cof trust`

Trust a project config file, or consent to an orchestration document's capabilities. A .yml/.yaml/.toon PATH, or a .json one with effects, is a document (shows the capabilities it needs and asks); anything else is a project config file (shows what it sets and asks).

| Option | What it does |
| --- | --- |
| `PATH` | Config file or orchestration document to trust (default: `circuitry.config.json` or `config.json` in the current directory). |
| `--yes`, `-y` | Trust without asking. |
| `--list` | List trusted files and whether each still matches. |
| `--config`, `-c` CONFIG | Config to resolve library sources from, for a document's use: ref: children (or use `CIRCUITRY_CONFIG`). |

## `cof untrust`

Stop applying a project config file you trusted.

| Option | What it does |
| --- | --- |
| `PATH` | Config file to untrust (default: `circuitry.config.json` or `config.json` in the current directory). |

## `cof version`

Print version. (also: `cof --version`)

## `cof mcp`

Run the circuitry MCP server (stdio transport).

## `cof tui`

Launch the terminal UI (needs the library textual).

## `cof man`

Show a cof man page through man, or print its roff when piped or given `--roff`.

| Option | What it does |
| --- | --- |
| `COMMAND` | Command to show the page for (default: cof itself). |
| `--roff` | Print the page's roff instead of showing it through man. |
