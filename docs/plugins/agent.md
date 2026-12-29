# agent

Runs a delegated coding-agent session — **pi** or **Claude Code** — as a
tool effect. Where a `prompt` effect is one model call, an `agent` effect is
a whole session with the agent's own tools on: it reads and edits files,
runs commands and tests, and iterates in a working directory for as long as
the effect's `timeout_ms` allows. The session goes through the CLI's own
login, the same way the `pi` and `claude_code` adapters do.

## It is not sandboxed

**The agent runs with your own permissions.** It can read, write and delete
anything your user can, run any program, and reach the network. Circuitry
does not sandbox it, and `cwd` is only where the session starts, not a
boundary. What narrows it is the engine's own tool lists. Both engines read
`tools` as an allowlist, but Claude Code also needs a permission mode for
the list to be the whole boundary:

- **pi:** `tools` (`--tools`) is an allowlist, the only tools the session
  has; `exclude_tools` (`--exclude-tools`) takes tools away from it.
- **Claude Code:** `tools` is an allowlist. `--tools` leaves the session
  exactly the built-in tools named in it, and `--allowedTools` runs those
  entries without a prompt. Under `dontAsk` a specifier narrows its tool:
  `Bash(pytest:*)` keeps `Bash` and allows only `pytest` calls. `mcp__`
  entries name MCP tools, not built-in ones. When `tools` is set and
  `permission_mode` is not, the session runs under `dontAsk`: the listed
  tools run, and every other call is denied, since nobody is there to
  approve it. When `tools` is absent, Claude Code's own default applies
  (`auto` in current versions, where Claude Code decides which calls to
  allow), so the session can edit files and run commands. An explicit
  `permission_mode` (`acceptEdits`, `auto`, `bypassPermissions`, ...)
  replaces `dontAsk`; under those modes a specifier no longer limits its
  tool, and Claude Code may approve calls the list does not name.
  `exclude_tools` (`--disallowedTools`) is a hard deny in every permission
  mode.
- **Tool names:** Claude Code's built-in names are its own and case-sensitive
  (`Read`, `Write`, `Bash`, ...); pi's are lowercase (`read`, `write`, ...). A
  pi list given to `engine: claude_code` leaves no built-in tool, so under the
  `dontAsk` default every call is denied. A `tools` list with only `mcp__`
  entries leaves no built-in tool either.

Claude Code also attaches a file that the task text mentions as `@path`,
whatever `tools` says. When the task holds somebody else's text (an issue, a
mail), set `env: {CLAUDE_CODE_DISABLE_ATTACHMENTS: "1"}`. An `@file` import in
the project's `CLAUDE.md` is then only text too.

`extra_args` come after the plugin's own flags, so a flag there can override
`--tools`, `--permission-mode` or `--setting-sources`: treat `extra_args` as
part of what narrows (or widens) the agent.

A Claude Code session with `tools` set can use only what is listed, so the
agent needs a tool that can write `result_file`: `Write`, or an unrestricted
`Bash`. The file is deleted before the session starts, so `Edit` cannot create
it, and a `Bash(...)` specifier for another command cannot write it.

Point `cwd` at the directory the work belongs in, and give an agent only
the tools its task needs:

```yaml
- type: tool
  name: review
  provider: agent
  params:
    engine: pi
    prompt: "Read the code under src/ and list the functions that lack tests."
    cwd: "{{input.repo}}"
    tools: [read, grep, find, ls]     # read-only: no bash, edit or write
```

Because of what it can do, `agent` is tagged with the `shell`, `fs-write`
and `network` capabilities: a document that did not come from your own disk
(a library asset, a `use: ref:` child) needs the same explicit consent
before its `agent` effects run as before its `shell` effects. The
`enabled_tools` allowlist in config can leave it out altogether.

## Repository settings

A Claude Code session would otherwise load the repository's own settings, and
some of them run code: hooks, an `apiKeyHelper` command, and the `.mcp.json`
servers all start in `-p` mode with no trust prompt. So by default a Claude
Code `agent` effect is isolated from the repository:

- **Settings:** the session runs with `--setting-sources user`. The
  repository's and the local project settings are ignored (their hooks,
  `apiKeyHelper`, `env` and permission rules). Your user-level settings
  (`~/.claude/settings.json`) still apply.
- **MCP servers:** none start. The session gets `--strict-mcp-config` with
  no `--mcp-config`; to give it a server, pass one explicitly:
  `extra_args: ["--mcp-config", "<file>"]`.
- **`CLAUDE.md`:** the root's `CLAUDE.md` is appended to the first prompt of
  each effect, including an effect that resumes an earlier session with
  `session` (the repair turn does not repeat it), under a heading that says
  Claude Code did not load it, because `--setting-sources user` also stops
  Claude Code from reading it. The root is the nearest directory, walking up
  from `cwd`, that holds a `.git` entry (a directory, or a file in a git
  worktree); with none, it is `cwd`. So outside any repository, a `CLAUDE.md`
  in `cwd` is appended. If a home directory is itself a git repository, its
  `CLAUDE.md` is the root file for every session under it that has no closer
  `.git`. Only that one file is read: not `CLAUDE.md` in a subdirectory, not
  `CLAUDE.local.md`, not `.claude/CLAUDE.md`, and not files it imports with
  `@`. A `CLAUDE.md` that is a link to a file outside the root is not read.
  A directory of that name, a dangling link, an unreadable file, and an empty
  or whitespace-only one add nothing, and the session still runs. Bytes that
  are not UTF-8 are read with replacement characters. `meta.raw.project_instructions`
  records the path that was appended.

To let Claude Code load the repository's settings the normal way, set
`trust_project_settings: true`. Then the repository's hooks and `apiKeyHelper`
command run, and its MCP servers start, without asking, and Claude Code reads
`CLAUDE.md` itself, so nothing is appended:

> **Only for a repository you trust.** `trust_project_settings: true` runs the
> repository's hooks and its `apiKeyHelper` command, and starts its MCP
> servers, without asking.

`trust_project_settings` applies to `claude_code` only; with `engine: pi` it
is an error.

pi is isolated differently: `--no-approve` makes pi ignore project-local files
for the run (its project settings directory, extensions and prompts). pi still
reads the repository's `AGENTS.md` itself, as it does in any session.

## Params

<!-- params: agent -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `prompt` | text or mapping | **an error** | The task. It can also be read from a file that a step before has written: `{file: {from: <state path>}, within: <folder>}`. |
| `engine` | text | the one in your config, else `pi` | Which program does the work. One of `pi` or `claude_code`. |
| `cwd` | text | the working folder | The folder to work in. |
| `model` | text | the program's own choice | Which model to use, by the name that the program has for it. |
| `thinking` | text | pi's own choice | How much pi lets the model think, such as `low` or `high`. Only with `engine: pi`. |
| `permission_mode` | text | `dontAsk` with `tools`, otherwise Claude Code's own choice | What Claude Code may do without asking, such as `plan` or `acceptEdits`. Only with `engine: claude_code`. |
| `trust_project_settings` | true or false | `false` | Lets Claude Code use the settings that the project itself brings, which can start programs. Only with `engine: claude_code`. |
| `tools` | list of texts | all that the program has | The only tools that the agent may use, by the names that the program has for them. |
| `exclude_tools` | list of texts | none | Tools that the agent may not use. |
| `session` | text | a new session | Goes on with an earlier session: the `meta.raw.session_id` of its step. |
| `extra_args` | list of texts | none | More options for the program, as on its command line. |
| `env` | mapping | none | Environment variables to set for the program. |
| `unset_env` | list of texts | `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` | Environment variables that the program doesn't get to see. |
| `result_file` | text | **an error** with `result_schema`, otherwise `value` is the agent's last answer | A JSON file that the agent has to write. What is in it is then the step's `value`. |
| `result_schema` | mapping | any JSON will do | A JSON Schema, which says what `result_file` has to look like. If it doesn't fit, the agent gets one chance to repair it. |
| `transcript` | text | a file in a temporary folder | The file to write what the agent did into. |

<!-- /params -->

More about some of them:

- `prompt` is written to a temporary file that pi attaches with `@<file>`, or
  sent to Claude Code on stdin — never put in the command line. In place of a
  text it can be `{file: {from: <state path>}, within: <dir>}`: the task is then
  read from a file named in state when the effect dispatches; see
  [A prompt from a file](#a-prompt-from-a-file).
- `engine` is `runtime.plugins.agent.engine` when the step doesn't have it, else `pi`.
- `model` is `provider/id` for pi, and a model name or alias for Claude Code.
- `thinking` is `off`, `minimal`, `low`, `medium`, `high`, ...
- `permission_mode` is Claude Code's `--permission-mode` (`acceptEdits`, `plan`,
  ...). It is `dontAsk` when `tools` is set, which an explicit value replaces;
  otherwise Claude Code's own default (`auto`).
- `trust_project_settings: false` isolates the repository's settings and appends
  its root `CLAUDE.md`; `true` lets Claude Code load them, MCP servers included,
  without asking. Also accepts the strings `"true"` and `"false"`, since a
  template yields strings. See [Repository settings](#repository-settings).
- `tools` must not be empty. pi: `--tools` (comma-joined), the only tools the
  session has. Claude Code: `--tools` with the built-in names in the list, and
  `--allowedTools` with every entry; `mcp__` entries are not built-in tools, and
  a list of only those leaves none. Claude Code's built-in names are
  case-sensitive (`Read`, not `read`).
- `exclude_tools` is `--exclude-tools` for pi, and for Claude Code
  `--disallowedTools`, a hard deny in every permission mode.
- `session` resumes the session with this id (pi `--session`, Claude Code `--resume`).
- `extra_args` go after the plugin's own flags, so they can override them.
- `unset_env` replaces the default list.
- `result_file` and `transcript` are relative to `cwd`; an absolute path, or one
  with `..`, may point anywhere. `transcript` is JSONL: its parent directory is
  created, and the file is appended to across the session's turns, including the
  repair turn, as the session goes. Without it, the transcript goes to a
  temporary directory nothing removes (see
  [What lands in state](#what-lands-in-state)).

The session's environment is yours, minus the variables that would make the
CLI think it runs inside a parent pi or Claude Code session (`PI_SESSION_ID`,
`CLAUDECODE`, ... — always removed), minus `unset_env`, plus `env`. Removing
the API-key variables by default makes the CLI use its own login rather than
bill a key that happens to be exported.

Both engines save the session (pi in its session directory, Claude Code in
its project history), so a later effect can resume it with `session`.

## A prompt from a file

A workflow that builds long task prompts outside the document (a step writes
one file per item) can hand the session the file instead of the text, so the
text never passes through state:

```yaml
- type: tool
  name: implement
  provider: agent
  params:
    prompt:
      file: {from: prime.prep.value.prompt_file}
      within: {from: input.work_dir}
    cwd: {from: input.work_dir}
```

The form and its rules are a `prompt` effect's [`file: {from: <state path>}`](../orchestration-reference.md#reading-a-prompt-file-at-dispatch-file-from-state-path):

- **Read once, used verbatim.** The state value is the file's path. The file
  is read when the effect dispatches, once per execution of the effect and
  before its first attempt; a retry and the repair turn use that same text. It
  is not rendered (no mustache), so a text that contains `{{` reaches the
  session as written.
- **`within` is required:** a literal absolute path or `{from: input.<name>}`.
  A relative path resolves against it, and after symlinks are resolved the
  file must be inside it. A limited document's `within` must be inside its own
  project; a document run by path may name any directory; a document generated
  at run time cannot use the form. `cof check` rejects any other `within`.
- **Errors fail the effect**, so `on_error` applies, naming the effect,
  `params.prompt` and the path: no such file, not a regular file, outside
  `within`, unreadable, not UTF-8, larger than 1 MiB, or a state value that is
  not a path string. The session never starts, and the effect is not retried.
- **State records the file, never its text.** `meta.template_files` holds one
  `{field: "params.prompt", path, sha256, chars}` entry, and
  `meta.params_rendered.prompt` keeps the `{file, within}` form with the
  resolved paths. The text appears nowhere in `--out`, `--live-state`, events
  or persistence.
- **`params_json` cannot supply the form**, because `within` is a trust
  boundary and `params_json` is rendered from state (the same rule as
  `systemone`'s `within`). With `params.prompt` in the form, `params_json` must
  not set `prompt` at all; it may still set the other params (`engine`,
  `model`, `cwd`, `tools`, ...). Both are errors in `cof check` when the raw
  `params_json` shows them, and at dispatch otherwise.

A string `prompt` behaves as before. electricity checks the form the same way
when it compiles a document, and runs the `agent` tool too, with the same
contract this page describes.

## The result contract

Without `result_file`, `value` is the agent's final reply text.

With `result_file`, the prompt gets a short closing section naming the
file's absolute path (and the schema, when given), and `value` is the
file's parsed JSON. A file left over from an earlier run is deleted before
the session starts, so only this session's result counts — wherever the
path points, so do not aim it at a file you want to keep. When the
session ends and the file is missing, is not JSON, or does not match
`result_schema`, the **same session** gets exactly one repair turn: it is
resumed with a short prompt that quotes the errors. If the file is still
invalid after that, the effect fails with those errors (`on_error`
applies); `meta.raw` still records the session, so you can inspect or
resume it.

```yaml
- type: tool
  name: fix_issue
  provider: agent
  timeout_ms: 3600000          # one hour for the whole session, repair turn included
  params:
    engine: claude_code
    cwd: "{{input.repo}}"
    prompt: |
      Fix the failing test described below, then run the test suite.

      {{input.issue}}
    tools: [Read, Grep, Glob, Edit, Write, "Bash(pytest:*)"]   # Bash only for pytest
    exclude_tools: [WebFetch, WebSearch]
    result_file: .agent/result.json
    result_schema:
      type: object
      properties:
        summary: {type: string}
        tests_pass: {type: boolean}
      required: [summary, tests_pass]
```

`tools` gives the session reading, searching, editing and writing. `Bash` is
limited to `pytest` commands. Because `permission_mode` is left out, the
session runs under `dontAsk`: any other call is denied, since nobody is there
to approve it. `Write` is what lets it write the result file (`Edit` cannot create it: the
file is deleted before the session starts).
`exclude_tools` keeps `WebFetch` and `WebSearch` out even if they are later
added to `tools`.

`prime.fix_issue.value.tests_pass` is then a real boolean a later `if` can
branch on.

## What lands in state

`value` is the parsed result (or the final text). `meta.raw` holds:

| Key | Meaning |
|---|---|
| `engine` | `pi` or `claude_code` |
| `model` | `params['model']` when set; otherwise the model the CLI itself reports (Claude Code's `system`/`init` line, pi's own assistant message), kept up to date with the latest one the CLI reports; `null` until either names one |
| `session_id` | The session's id — pass it to a later effect's `session` to continue it |
| `turns` | Model turns, summed over the session and its repair turn |
| `tool_calls` | Tool calls the agent made |
| `tokens` | `{sent, received}`: input tokens (cache reads and writes included) and output tokens; `null` when the CLI reported none |
| `cost` | The CLI's own cost figure in USD — present only when it reports one |
| `repair_turn` | Whether the repair turn ran |
| `transcript` | Path of a compact JSONL log: a header per turn, a line per tool call and per reply, written as the session goes; `null` until a turn completes — the file itself can already exist and hold real content before that (a turn that fails before completing one leaves it in place only when `params['transcript']` named its own path; otherwise it's removed with the rest of the session's scratch files) |
| `context_tokens` | Input tokens of the session's last model request (input, cache reads and cache writes), or `null` |
| `context_window` | The model's context window, when the CLI reported one at the end, else `null` |
| `tool_counts` | Per tool name: `{calls, ms}` (calls made, total time spent in that tool) |
| `turn_tokens` | Input tokens per model request over the whole session, oldest first, at most the last 512 |
| `turn_started_at` | When each turn in `turn_tokens` started (ISO 8601, UTC), in the same order: pi's `turn_start` event, or its assistant `message_start` when there was none. Claude Code prints nothing when a turn starts, so there it is the time its message's first line arrived, after the request went out |
| `turn_cached_tokens` | How much of each turn's input in `turn_tokens` was read from the provider's cache, in the same order. Cache reads only, like `meta.tokens_cached_in`: input written to the cache is new input |
| `files_changed`, `lines_added`, `lines_removed` | Counted from edit/write tool calls' own arguments (line counts only, never file content); `null` until a recognised call makes one |
| `permission_mode` | Claude Code only: the `--permission-mode` passed (`dontAsk` by default when `tools` is set), or `null` when none was passed |
| `project_settings` | Claude Code only: `isolated` (the default) or `trusted` (`trust_project_settings: true`) |
| `project_instructions` | Claude Code only: the path of the repository's `CLAUDE.md` appended to the prompt, or `null` |

`turn_started_at` and `turn_cached_tokens` always have one entry for each
entry of `turn_tokens`, and never a `null`: when the CLI didn't report the
value for one of those turns, or `turn_tokens` is empty, the key is absent.

Without `params['transcript']`, the transcript stays a file in the system's
temporary directory; it never goes into state itself, and nothing removes
it. With it, the transcript is written at that path instead, and no
temporary directory is left behind.

`meta.tokens_sent`, `meta.tokens_received` and `meta.cost_usd` hold the same
totals as `raw.tokens`/`raw.cost` — the session's usage over every turn,
including a repair turn — under the fields a `prompt` effect uses, so
`runtime.last_run.totals` and the live token counts a running orchestration
shows count this effect like any other. `meta.tokens_cached_in`/
`meta.tokens_cache_write` (input tokens the session's model calls read
from/wrote to the provider's cache, already folded into `tokens_sent`
above) are set the same way, only when the session's usage reported one —
absent, not `null`, otherwise.

## Live progress while the session runs

While the CLI streams its output, the effect's node gains `meta.live` — a
summary written the same way `meta.waiting_for` already is (through
`Store.set`), so it reaches `--live-state` with no new event type, and
goes through the same secret scrubbing a tool's result does. It holds
only numbers, times, ids, the model name and tool names:

| Field | Meaning |
|---|---|
| `v` | `1` |
| `engine`, `model`, `session_id`, `transcript` | As in `meta.raw` — `transcript` is set from the first moment, before the CLI has even printed anything |
| `attempt`, `phase` | The tool attempt (1, 2, …) and `"turn"` or `"repair"` |
| `started_at`, `updated_at` | ISO times; `updated_at` also serves as a heartbeat |
| `turns`, `tool_calls` | So far |
| `tools` | Per tool name: `{calls, ms}` |
| `current_tool` | `{name, started_at}` while a tool runs, else `null` |
| `tokens_sent`, `tokens_received`, `cost_usd` | So far; `null` where the CLI doesn't report them live (Claude Code: `tokens_received` and `cost_usd`) |
| `tokens_cached_in`, `tokens_cache_write` | Cache reads and writes so far |
| `context_tokens`, `context_window`, `turn_tokens`, `turn_started_at`, `turn_cached_tokens` | As in `meta.raw`, but the three `turn_` lists only cover turns so far |
| `files_changed`, `lines_added`, `lines_removed` | As in `meta.raw` |
| `earlier_attempts` | `{tokens_sent, tokens_received}` from attempts before this one, present from the second attempt on |

Published at most once a second; a change inside that second still goes
out within about a second of it, even without a further change — a long
tool call's own start is never more than about a second stale. Tool names
are kept as the CLI reports them (MCP tools included), capped at 64
characters and 32 distinct names; the rest count under `other`.

**Never in `meta.live`, `meta.raw` or `--events`:** the prompt text, reply
or thinking text, tool arguments, tool output, file contents, the
environment, or error text from inside the session.

A retried attempt gets a fresh `meta.live` (removed at the start of the
attempt, with the other per-attempt keys) carrying `earlier_attempts` from
attempts before it. The repair turn continues the same `meta.live`
(`phase: "repair"`). `meta.live` is removed once the attempt ends,
success or failure — except when the run itself is interrupted (Ctrl-C,
SIGTERM, SIGHUP): it is then left in place, the only record of that
attempt's session id and transcript, and a watcher shows it as stopped.
`cof run --resume` reuses a finished node, which has no `meta.live`; it
reruns an unfinished one, which first removes any stale `meta.live` left
from before the interruption.

A plain `prompt` effect carries its own, differently-shaped `meta.live`
while a streaming adapter's reply is still arriving, published the same
way (`Store.set`, at most once a second) and removed the same way (every
exit of the attempt) — see ["Streaming adapters and a prompt's live
progress"](../orchestration-reference.md#streaming-adapters-and-a-prompts-live-progress)
in the orchestration reference.

### The transcript's JSONL lines

Each line is one JSON object with a time (`t`) and a `type`:

- `turn` — `label` (`"turn"` or `"repair turn"`) and `session_id`, written
  before that turn's CLI call starts;
- `tool_start` — `id`, `tool`, and a short, content-free `target` (the
  path for a read/edit/write call, the first 120 characters of a command,
  or the pattern — and path, when given — for a search);
- `tool_end` — `id`, `ok`, `ms`, and `lines_added`/`lines_removed` for an
  edit/write/multiedit call whose target was recognised;
- `reply` — the first 300 characters of a reply's text.

It is written as the session goes: the file already exists, with its
first `turn` line, before that turn's CLI call even starts — not only
once each turn finishes.

## Timeouts and cancellation

The session runs in its own process group. The effect's `timeout_ms`
bounds the whole session, the repair turn included — set it generously,
since `runtime.tools.timeout_seconds` (300s unless configured) applies
otherwise. On a timeout, or when the run is cancelled (Ctrl-C, SIGTERM,
SIGHUP), the whole group is stopped: the CLI and everything the agent
started.

When a turn times out or the CLI fails after the session has an id (a
`session` param, or an earlier successful turn in this same effect) or an
earlier turn in this effect has completed, the effect ends as an error
(`ok: false`, so `on_error` and retries behave exactly as for any other
tool failure) whose `meta.raw` still carries the keys a success has —
`session_id` so a later effect can resume it with `session`, `transcript`
so it can be inspected — plus `timed_out: true` when it was a timeout.
`meta.error`'s text is unchanged: it still names the session and the
transcript. Usage already spent before the failure is still counted, the
same split a retried `prompt` effect's own tokens record uses: under
`meta.tokens_sent_total`/`meta.tokens_received_total`, not
`meta.tokens_sent`/`meta.tokens_received` (those hold the attempt that
decided the outcome, so they are absent on a failure); `meta.cost_usd` isn't
set on a failure either. A turn that fails before either (nothing yet
worth reporting) raises instead. What decides "nothing yet worth
reporting" is whether a turn has ever completed, not whether
`params['transcript']`'s file already exists: that file now exists, with
a `turn` header line, from the moment the first turn's CLI call starts, so
a `params['transcript']` path left over from an earlier, unrelated run no
longer turns a true first-turn failure into an `ok: false` result the way
it did before — it always raises.

## Configuration

`runtime.plugins.agent` in your config file:

```json
{
  "runtime": {
    "plugins": {
      "agent": {
        "engine": "claude_code",
        "pi": {"binary": "~/.local/bin/pi"},
        "claude_code": {"binary": "/opt/claude/bin/claude"}
      }
    }
  }
}
```

- `engine` — the engine an effect gets when its params name none (`pi`
  when unset).
- `pi.binary` / `claude_code.binary` — an absolute path (`~` is expanded)
  that replaces the `PATH` search for `pi` / `claude`.

`cof doctor` reports the plugin ready when at least one engine's CLI is
found, and names each engine's state. A missing CLI for the engine an
effect asks for fails that effect with a message naming the setting.
