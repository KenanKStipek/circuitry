# Running

You start a run from the command line or from the terminal UI; both are in this chapter. A program, a Claude session or a web service can start one too, which is [Embedding](19-embedding.md). One runtime sits under all of them, so an orchestration behaves identically whichever door it came in by (except for the host settings in its `runtime:` block: a file you name by path applies them, a document a library, tool or network caller hands in does not — see [Trust](12-trust.md#what-a-document-can-set)) — and one record comes out of all of them: the state graph, which is the complete decision record of the run.

## The CLI: `cof`

| Command | What it does |
| --- | --- |
| `cof setup` | Interactive first-run: detect local backends, pick a model, write the global config. |
| `cof init` | Write a project config and a `hello.yml` in the current directory, and trust the config. `--yes` skips every prompt (scripted use). |
| `cof trust [path]` | Show what a project config sets, flag the host-sensitive settings, and — after you confirm (`--yes` to skip) — trust it so runs apply it. `--list` shows every trusted file and whether it still matches. A `.yml`/`.yaml` PATH instead shows the capabilities an orchestration document needs and consents to them. See [Trust](12-trust.md#trusting-a-project-config) and [Capability consent](12-trust.md#capability-consent-for-a-fetched-or-referenced-document). |
| `cof untrust [path]` | Stop applying a project config you trusted. |
| `cof doctor` | Run every extension's preflight `check()` and report, including the project config and its trust state; `--generate` also makes a live model call. Non-zero exit when anything fails. |
| `cof run <name-or-path>` | Execute an orchestration. Library entries by slash name (`learn/hello`), files by path. |
| `cof check <path>` | Validate against the schema and the static rules, then preflight the extensions it references. `validate` is the same command. `--skip-preflight` for structure only. |
| `cof score <name-or-path>` | Static per-effect complexity preview; no model calls. |
| `cof list` | Browse the library. `--extensions` lists compiled-in adapters, tool plugins, and runtime plugins; `--models <adapter>` asks an adapter what it can serve. |
| `cof info <name>` | An entry's description, interface, and resolved complexity settings with provenance. |
| `cof eject <name>` | Copy a library entry into the working directory for editing. |
| `cof inspect <path>` | Static metadata: effect counts and types, declared runtime hints. |
| `cof gen <name> "<goal>"` | Generate an orchestration from a sentence, single-shot: one turn of `agents/wizard` that always drafts. |
| `cof wizard --goal "…"` | Build one by conversation — clarifying questions, then a validated draft — via `agents/wizard`. |
| `cof library refresh <source>` | Fetch a remote library source into the local cache. The only library command that touches the network. |
| `cof fetch` / `cof run-library` | Retrieve and run a shared-library asset by id and version. `cof run-library` (and a `use: ref:` child of any document) asks before a first run that can shell out, evaluate Python, read, write or delete a file, read the environment, or reach the network — `--allow-capabilities` for a scripted/CI run. See [Capability consent](12-trust.md#capability-consent-for-a-fetched-or-referenced-document). |
| `cof mcp` | Run the MCP server on stdio (also `circuitry-mcp`). |
| `cof tui` | Launch the terminal UI (needs the `tui` extra). |
| `cof version` | Also `cof --version`, at the root command. |
| `cof man [command]` | Show a command's own manual page through `man`, or print its roff when piped or given `--roff`. `cof`'s pages also install into `share/man/man1` on `pip install`, so plain `man cof` finds them too. |

### `cof run`

```bash
cof run learn/hello -e name=World                      # inline inputs, repeatable
cof run triage.yml --state issue.json                   # inputs from a file
cof run triage.yml -e issue="parse_duration fails on 1h30m" --tail   # print only the final effect's value
cof run triage.yml --json | jq '.prime.reply.value'     # machine-readable state (automatic when piped)
cof run triage.yml --out state.json --pretty            # write the finished state
cof run issue_to_pr.yml --live-state agent.live.json    # mirror the state while it runs (≤ every 0.5 s, and at the end)
cof run issue_to_pr.yml --events agent.events.jsonl      # a JSONL stream of effect starts/ends, written as they happen
cof run issue_to_pr.yml --label "PR #412"               # literal text for this run's label; beats the document's own name:
cof run issue_to_pr.yml --dry-run                       # no model calls; rendered prompts and shapes
cof run issue_to_pr.yml --verbose                       # a start and a result line per effect, pass tags, timing
cof run --last                                          # re-run the previous invocation, without its --allow-capabilities
cof run issue_to_pr.yml --profile local                 # apply profiles/local.yml
cof run issue_to_pr.yml --profile-from-state runs/local.json  # reconstruct the profile a past run recorded
cof run triage.yml --adapter ollama --model llama3.2    # the run default, highest-priority layer
cof run issue_to_pr.yml --scoring --routing --explain-routing
cof run issue_to_pr.yml --scoring --decompose --decompose-out ./plans
cof run issue_to_pr.yml --skip-preflight                # run even if a check() reported not-ready
```

On a terminal, a run that went well ends with its result, between `Run succeeded` and the totals:

```
Run succeeded

prime.reply.value
Thanks for the clear report. I'll reproduce the failure on `1h30m` and post a fix here.

Totals: 4.1s  ·  3 effects  ·  ↑118 ↓61 tok
```

With a declared [`interface.outputs`](10-composition.md) it is each output under its name; without one, the value of the last effect that ran and has a value, under its path in the shadow state. Inside an `if`, a loop, a dynamic or a reflector, that is the last effect that ran in it; a `report` doesn't count, and an effect under `finally:`, which cleans up, counts only when nothing else has a value. Text is shown as it is, a list or an object as YAML. After 40 lines of a value, `cof run` says how many more there are; `--out <file>` or `--print` gives everything. A failed run shows its error instead, and with `--print`, `--json`, `--quiet` or `--tail` there is only what the flag asks for.

When stdout is not a terminal, `cof run` switches to `--json` with quiet output on its own, so it composes with `jq` and with scripts without flags. `--tail` overrides that when you want the raw final value. `--quiet` suppresses prose; `--config <path>` (or `CIRCUITRY_CONFIG`) points at a specific config file.

A `--state` path that doesn't exist is an error (`state file not found: ...`), not empty input, and the document's own `interface.inputs` are checked before anything runs: a missing `required: true` input fails the same way it would as a `use` child's input, a declared `type` is checked (and a `-e`/`--state` string coerced to it), and a `default:` fills in an omitted input. [Composition](10-composition.md#use--the-composition-effect) covers the full contract — it applies the same way here as it does to a `use` child.

### `cof gen` and `cof wizard`

Two ways to write an orchestration without writing YAML, and they are different artifacts. `cof gen` is single-shot: one goal in, one document out, from one turn of the `wizard` agent with `always_draft` set, so it drafts without asking, validates the draft and repairs it. A draft that still fails validation prints the errors and exits 1, writing nothing; a valid one is checked again exactly as `cof check` would before it is written, as the wizard returned it for `--format yaml` and converted for `json` and `toon`, and `gen` prints the path with the wizard's message, which names the assumptions it drafted on; `--out` names where the generated orchestration lands (default `./<name>.<ext>`), and `--live-state` separately mirrors the generation run's own state JSON while it's in progress. `cof wizard` is a conversation: the `wizard` agent handles one turn at a time — *interpret → ask-or-draft → validate → revise → gate* — and hands back either a question or a validated draft, with `done` true only when it is finished *and* the draft passed validation, so it cannot finish on invalid YAML. A turn whose own orchestration run fails (e.g. a small model returning non-JSON) prints a clean `Error:` line and exits 1, not a traceback. `--reply answers.txt` drives it headlessly. [The Wizard](../wizard.md) documents the turn contract.

## The TUI

`cof tui` is the same runtime with a keyboard: eight views, reachable by number (`3`, Inspect, is still a placeholder screen), every widget focusable without a mouse.

| Key | View | |
| --- | --- | --- |
| `1` | Library | browse entries, filter, read an interface, launch |
| `2` | Run | the launch form — inputs, profile, adapter and model, the four complexity switches as tri-state dropdowns — then live progress with a complexity column |
| `4` | Runs | the state inspector: a tree of every node in a finished run, values and `meta` side by side |
| `5` / `6` | Doctor / Settings | preflight results; the resolved config and where each value came from |
| `7` | Validate | `cof check` with the warnings channel visible |
| `8` | Chat | the wizard, conversationally |
| `9` | Profiles | edit a named profile: the effect tree with a picker and a toggle per row |

`?` shows the help overlay; `q` goes back, then quits; `Ctrl-C` quits from anywhere. [Terminal UI](../tui.md) is the full tour.

## Anti-patterns

**Parsing prose output.** `cof run` prints for humans on a terminal and JSON when piped. Scripts read `--json` or `--tail`; nothing else is stable.

## See also

- [Terminal UI](../tui.md) · [The Wizard](../wizard.md).
- [Commands and options](options.md) — every option of every command.
