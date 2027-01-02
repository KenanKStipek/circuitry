# Circuitry Orchestration Reference

This document is the canonical reference for writing Circuitry orchestration YAML files. It covers every effect type, all fields, state path addressing rules, patterns, and antipatterns. `cof wizard` and `cof gen` prompt with the wizard's prime, `WIZARD_PRIME_V1` in `src/circuitry/core/primes.py`.

The machine-readable counterpart is `src/circuitry/schema/orchestration.schema.json`, which is used by `circuitry validate` to enforce structural correctness.

---

## Overview

Circuitry separates two worlds:

- **DOL (Domain Object Language)** — the declarative YAML plan. Defines topology, control flow, and model invocations. Does not execute anything directly.
- **Runtime** — deterministic, append-only execution. Reads the DOL, executes it exactly, and records results into hierarchical state.

This means an orchestration YAML is a pure data structure. The runtime is the engine.

---

## File Structure

Top-level fields of an orchestration YAML file:

| Field | Type | Required | Default | Description |
|-------|------|----------|---------|-------------|
| `effects` | array | **yes** | — | Ordered list of top-level effects to execute |
| `adapter` | string | no | from config.json | Adapter: e.g. `ollama`, `openai`, `anthropic`, `litellm`, `cyberdiner` (job queue; `model:` is a tier), `pi` / `claude_code` (a coding-agent CLI through its own login — see [below](#coding-agent-cli-adapters-pi-and-claude_code)), `host_claude` (MCP-only — see below), `scripted` (deterministic, no-network replies for testing — see below). Full compiled-in list: `cof list --extensions` |
| `model` | string | no | from config.json | Model identifier (e.g. `llama3.1:8b`, `gpt-6-luna`, `claude-sonnet-5-6`). With none here, in config or on the command line, each adapter uses [its own default](./guidebook/11-configuration.md#when-nobody-chooses) |
| `flow` | string | no | `chain` | Top-level flow for the implicit root dynamic. `chain` or `tree` |
| `version` | string | no | — | Free-form version string for **this document**, e.g. `"1.2.0"` |
| `interface` | object | no | — | Declared `inputs` / `outputs` — see [Interface](#interface) |
| `finally` | array | no | — | Cleanup effects, run after `effects` completes — success, failure or cancellation alike. The first signal that arrives while one of these is itself running does not cut it short — see [Resuming a Run](#resuming-a-run-cof-run---resume) below. Also legal on a `dynamic` effect, nowhere else — see [`dynamic`](#dynamic) and [Errors](./guidebook/06-errors.md) |
| `rules` | array | no | — | What must always or never happen in a run, whatever the models say. `cof check` proves it — see [Rules](#rules) |
| `prompts` | object | no | — | Declared prompts — named text any template in the document can splice in with `{{> name}}`. See [Prompt composition](#prompt-composition) |
| `name` | string | no | — | What this orchestration is called: a Mustache template rendered once when the run starts, against `{{input.*}}` only, into the run's label — see [Labelling a Run](#labelling-a-run) |
| `description` | string | no | — | Plain text saying what this orchestration does. It changes nothing about a run |

Two other top-level keys feed the run's configuration, `runtime:` and `plugins:` (below). A top-level `label:`, in any case (`Label:`, `LABEL:`), is refused when the document loads (`top level: key 'label' is now 'name' — use name: instead.`). Any other key is ignored, and `cof check` says so — see [What `cof check` and `cof run` reject](#what-cof-check-and-cof-run-reject). How much of `runtime:` and `plugins:` applies depends on how the document reached `cof`:

- **`runtime:`** — `runtime.complexity` (see [Complexity Configuration](./complexity-config.md)) and `runtime.state` (e.g. `record_children`, see [Complete record](#complete-record-opt-in)) always apply; each replaces the config-level block of the same name. `runtime.limits` always applies, too, and can only lower the config's: see [Limits for a Whole Run](#limits-for-a-whole-run). Every other key — `adapters`, `plugins`, `persistence`, `record_to` (what writes a run down: [Recorders](./recorders.md)), `library`, `mcp`, `max_concurrency`, `concurrency_groups` (see [Concurrency Limits](#concurrency-limits)), anything else — is a host setting.
- **`plugins:`** — the old way to name [recorders](./recorders.md), by their modules; `runtime.record_to` is the new one. An entry config.json already lists in `plugins` or `enabled_plugins` always loads; any other is a host setting too.

config.json itself is documented in [Configuration](./guidebook/11-configuration.md); [`config.example.json`](https://github.com/kenankstipek/circuitry/blob/main/src/circuitry/bundled/examples/config.example.json) shows the documented keys, and [`.env.example`](https://github.com/kenankstipek/circuitry/blob/main/src/circuitry/bundled/examples/.env.example) shows every hosted adapter's and tool's credential/endpoint environment variable, with realistic placeholders ([Recorders](./recorders.md) has the variables of each recorder). The private `.env` `cof setup` writes at `~/.config/circuitry/.env` is loaded automatically, before config resolution, by every host entry point — the `cof` CLI, the TUI, the MCP server, and the REST trigger service; see [Configuration](./guidebook/11-configuration.md) for exactly how.

**A file you run by path is trusted**, like a script you run: `cof run ./my.yml`, `cof check` / `cof score` on a path, a local file picked in the TUI Run view, the SDK's `run_orchestration(orchestration_path=...)` and scheduler jobs apply the document's whole `runtime:` block and `plugins:` list — unless that path resolves (symlinks followed) inside a refreshable (e.g. `github`) library source's own cache directory, which is fetched content regardless of what string named it and stays limited like a bare library-name run, on every surface (CLI, TUI, SDK, MCP, REST). When a trusted document includes host settings, `cof run` prints one line on stderr naming them (keys only, never values), and `cof check` shows the same line:

```
Warning: Applied host settings from my.yml: runtime.adapters.openai.base_url, plugins: acme.telemetry
```

`runtime.plugins.<name>` and `runtime.adapters.<name>` merge into the host's config key by key, not whole-block replace: a document setting `runtime.plugins.sqlite.*` does not drop the host's `runtime.plugins.shell.*`, and one setting `runtime.adapters.ollama.timeout_seconds` does not drop another adapter's config. The exceptions are `runtime.plugins.shell.allowed_commands` and `runtime.plugins.service.allowed_commands`: when the host pins either, the effective list is always the intersection of the host's and the document's, never the document's outright — the `runtime:` keys a trusted document cannot simply override (see [Host settings versus orchestration documents](./threat-model.md#6-host-settings-versus-orchestration-documents)). `runtime.secrets` merges by name: a document's `runtime.secrets.<name>` is added to the host's secrets, and one with a host secret's name replaces that definition for the run; the notice names it as `runtime.secrets.<name>`, never where it is read from (see [Secrets](#secrets-in-http-headers-and-a-subprocess-tools-env)).

**A document that arrives any other way is limited** to `runtime.complexity`, `runtime.limits` and `runtime.state`: `cof run <library name>` (bundled, folder and github sources), `cof run-library` and `run_shared_orchestration`, the MCP `run_orchestration` / `validate_orchestration` tools, the REST trigger, and plans a model generates. The TUI's Library view's "run this entry" is limited the same way whatever the source, and its Chat view's "run it now" is limited too — saving a model-generated draft to disk does not make it a file you named by path. Run that saved file with `cof run f.yml`, or pick it from the Run view's own local-file list, to trust it like any other local file. Every limited document's host settings are ignored, with a warning from `cof run` (on stderr) and `cof check` naming each key, and an unlisted `plugins:` entry is skipped. `use:` children never contribute their own `runtime:` or `plugins:` — they run on the parent's settings.

This is the trust boundary for someone else's orchestration: the document decides what the run does, never where an adapter sends prompts and credentials, which binaries a tool runs, or where state is stored. `cof fetch` followed by `cof run ./fetched.yml` is running the file by path, so read a fetched file before you run it that way — unless the saved copy's path itself lands inside a configured library source's cache directory, which stays limited for the reason above. A host that only ever runs its own documents can trust every document with `trust_orchestration_runtime: true` in config.json (or `CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME=1`) — see the [threat model](./threat-model.md#6-host-settings-versus-orchestration-documents) for what that exposes.

**About `version`.** It is the author's own version string for the file — a changelog handle, nothing more. It is **not** a schema version and **not** a feature gate: the runtime reads it and ignores it, and no behaviour anywhere keys off its value. Numbers are still accepted for back-compat with files written before this was pinned down, but a string is canonical. Omit the field entirely unless you are actually versioning the document.

**Minimal valid file:**
```yaml
adapter: ollama
model: llama3.1:8b

effects:
  - type: prompt
    name: greet
    template: "Say hello!"
```

---

## What `cof check` and `cof run` reject

`cof check` and `cof run` apply one structural check to a document before anything in it runs — `cof run` does not start a document `cof check` rejects, so it cannot fail halfway with earlier effects already done. A `use` child loaded by `path:` or `ref:` gets the same check when it loads, as an `inline:` child always has (`validate: false` on the `use` turns it off). `cof check` on a root applies this recursively to every `use: path:` (and the deprecated `use: orchestration:`) child reachable from it, compiling each one the way a run of the root would reach it — same resolution, same project boundary, same trust — so a child that fails to resolve, parse, validate or compile fails the root's own check too (#832), named by its own path relative to the root, with the same error message a run would raise reaching it; `--json` carries the same errors, each at the step of the root that leads there. A failure absorbed by any effect on the path from the root's own effect list down to it — the failing `use` itself, or an enclosing `use`/`dynamic`/`loop` (in the same document, or in one above it reached through a `use`) whose own `on_error` absorbs a failure anywhere in its own subtree: `skip`/`continue` for `use`/`dynamic`, `break`/`continue` for `loop` — is a warning instead, naming the child, the same soft-dependency treatment preflight already gives an adapter every referencing effect tolerates losing (below) — the run swallows that same failure rather than stopping on it. An `if`'s own `on_error` never absorbs it: it covers only a failed condition, never the branch it takes, so a broken child in a taken branch still fails the check even under `on_error: continue`. This recursive walk is `cof check`'s own: `cof run` never repeats it before starting, so the opening sentence's guarantee is about the root document itself, not its children — a root rejected only because of a child that fails this walk still starts under `cof run` and runs every effect before the failing `use`, rather than refusing to start at all. A `ref:`/`inline:` child is its own, independently checked document (or generated at run time) and is not walked this way, apart from the tools it names (below); the deprecated `use: orchestration:` field is still followed when it falls back to the library, but checked limited rather than inheriting the root's trust, the same as the run itself treats it once it falls back. Beyond the schema:

- **A repeated key** in one mapping — two `template:` lines, two `effects:` blocks — is an error naming the key and where it is, in every document the runtime loads, YAML or JSON (a file, a library ref, a `use` child, `inline:` included). YAML and JSON on their own would each keep only the last one. A YAML document names both lines; a JSON document names the key's path, since `json.loads` carries no line numbers of its own.
- **An unknown key** on an effect or at the top level is ignored, so it is reported. One that is a near miss of a key that effect knows — `whlie:`, `max_iteration:`, `temlpate:`, or `adapter:` on a `prompt` where `provider:` belongs — is an **error** naming the key it meant. Any other unknown key is a **warning**. Inside `each:`, `if:`/`while:` conditions, `retries:`, `messages:` and `assets:` entries, every key is known, so any other key is a schema error.
- **A misspelled value** says what it was meant to be, by the same rule: `type: promt` can only be `prompt`. So do `flow`, `prompt_type`, `mode`, `on_error`, `resume`, the type of an input and a tool's `provider`. For the name of an adapter it is a **warning**: a name that is close to none can be an alias in another configuration, and preflight reports it.
- **A tool that doesn't exist** is an error naming the step, with `--skip-preflight` too: no machine has it. `cof check` looks for one in the documents that a document uses as well, those of a library and the text of an `inline:` included. A run starts all the same, and only that step fails, under its `on_error`.
- **A wrong parameter of a tool** is an error where the tool would refuse it, and a **warning** where it would only ignore it: see [Checked before the run](#tool-params-checked). In the documents that a document uses, `cof check` looks for what a tool would refuse and for a misspelled parameter.
- **`runtime.complexity` settings that can't work** (bands without a last one for every score, `routing` without `scoring`, a misspelled weight), in the config or in the document, are an error that names the file.
- **An `interface.inputs` default that doesn't match its declared `type`** is an error naming the input, the type and the value — the same rule a caller-supplied value is checked against once it's filled in, but without that check's string coercion: a YAML/JSON default is already a typed value, not a CLI `-e`/`use:` value crossing as text, so a quoted numeral (`default: "3"` for an `integer` input) is flagged with a hint to remove the quotes rather than silently accepted.
- **A loop needs exactly one of `each` or `while`.** One with neither would run zero passes and report a clean termination.
- **A malformed Mustache template** — an unclosed tag (`{{input.topic}`), a section closed under the wrong name — is an error naming the field, wherever a template is rendered: a prompt's `template` or `messages`, a `yield`'s `template`, a declared prompt, a tool's `prompt`, `params` and `params_json`, a model-mode `if`/`while` template, a decision-mode one's `question`, `state` and `criteria`, a `use` effect's `inline` and string `inputs`. Were one to reach a run anyway, rendering it fails the effect under its `on_error`; the raw text is never sent on. A partial tag (`{{> name}}`) is well-formed in the fields [Prompt composition](#prompt-composition) lists — subject to its own checks there — and still unconditionally an error everywhere else (see [Mustache Template Interpolation](#mustache-template-interpolation)).
- **`group:` on anything but a `tool`/`prompt` effect** is an error — a container (`dynamic`, `loop`, `use`, `if`, `reflector`) never dispatches itself, so it can never hold the concurrency-group slot the field would name. **A `group:` name `runtime.concurrency_groups` doesn't define** is also an error. See [Concurrency Limits](#concurrency-limits).
- **A `prompt` effect's `schema:`** (and the `cel` tool's `params.schema`, the `agent` tool's `params.result_schema`) must itself be a well-formed JSON Schema: a `multipleOf` that isn't a number greater than zero (`NaN`/`Infinity` included), a `$ref` chain of more than 200 consecutive resolutions at one instance location (a genuine two-schema cycle included), or a `$ref` to another file or address (a schema is never fetched; put what it needs under `$defs`), is an error naming the field, checked when the document is checked and compiled — never a crash or a hang once the document actually runs.

`cof check` lists every schema violation sorted by its path and then its message, never by the order the underlying JSON Schema library happened to raise them in, and a non-string mapping key in a violation's path (a float/bool/null YAML read as a key) renders as the key's own text rather than dropping that violation from the list.

`cof check` also **warns** when a tool's `params.args` holds a value YAML read as a number, boolean or null: the tool receives `str()` of it, so an unquoted `0x1` arrives as `1`, `off` as `False`, `-0` as `0`. Quote the argument.

### Problems as data

`cof check --json` has every error and warning a second time under `problems`, the errors first, for a program that shows them in the text of the document:

```json
{
  "code": "unknown-key",
  "severity": "error",
  "message": "effects[0]: unknown key 'templte' on a 'yield' effect — did you mean 'template'? As written it is ignored.",
  "document_path": "effects[0].templte",
  "span": {"start": {"line": 3, "column": 4, "offset": 44}, "end": {"line": 3, "column": 11, "offset": 51}},
  "fix": {
    "span": {"start": {"line": 3, "column": 4, "offset": 44}, "end": {"line": 3, "column": 11, "offset": 51}},
    "text": "template"
  }
}
```

`message` is the sentence that `errors` or `warnings` has. `span` is where it is in the file: a key, a value or a whole step, from `start` up to, not including, `end`; `null` for the document as a whole and for a problem outside of it. `line` and `column` count from 0, `column` in characters, and `offset` is in bytes of the file. A problem in something used through an alias (`*name`, `<<`) has the place where it is used. A TOON document has no places.

`fix` is the one edit that puts the problem right: `text` in place of what its own `span` covers. It is there only if there is a single clear one, such as the known key or value for a misspelled one, the new name for an old one, or a missing `state.` or `input.`, and `null` for everything else.

A problem with the code `broken-rule` also has `way`: how a run comes to break the rule, as a list of `{"step": ..., "what": ...}`. And if the document has [`rules:`](#rules), the output has a key `rules` with the result of each.

A program should treat a code it doesn't know like `other`: later versions may have more.

| Code | |
|---|---|
| `yaml-syntax` | the text isn't YAML |
| `json-syntax` | the text isn't JSON |
| `duplicate-key` | a mapping has the same key twice |
| `empty-document` | there is nothing in the file |
| `unsupported-format` | the file isn't YAML, JSON or TOON |
| `unknown-key` | nothing reads this key |
| `renamed-key` | the key has another name now |
| `misplaced-key` | the key is known, but not here |
| `missing-key` | something the step or the document needs isn't there |
| `conflicting-keys` | two keys that exclude each other, or neither of them |
| `wrong-type` | the value is of the wrong kind, such as a list for a text |
| `invalid-value` | the value isn't one of those allowed |
| `invalid-name` | a step can't have this name |
| `duplicate-name` | two steps of the same scope have this name |
| `unknown-type` | there is no such kind of step |
| `invalid-schema` | a prompt's `schema` is no JSON Schema |
| `invalid-params` | a tool's `params` are wrong |
| `unknown-tool` | there is no such tool |
| `template-syntax` | a template is malformed |
| `cel-syntax` | an expression is malformed |
| `unknown-state-path` | a path or a name that is nowhere in the state |
| `bare-input` | a template reads an input without `input.` |
| `prompt-reference` | `{{> name}}` or a declared prompt is wrong |
| `prompt-file` | the file of a prompt can't be used |
| `secret-reference` | a `{secret: ...}` is wrong, or in the wrong place |
| `secret-not-allowed` | this document may not name a secret |
| `unknown-step` | a rule names a step that isn't there |
| `broken-rule` | a run can break a rule of the document |
| `undecided-rule` | nobody can say before a run whether a rule of the document holds |
| `unknown-group` | a concurrency group that isn't configured |
| `invalid-config` | a setting is wrong, or the file it is in isn't used |
| `use-cycle` | documents use each other in a circle |
| `child-document` | a document that a `use` step runs has a problem |
| `ambiguous-path` | a `use` step's path leads to two files: beside the document, and where the run starts |
| `not-allowed` | the configuration doesn't allow a tool or an adapter |
| `not-ready` | something a run needs isn't there on this machine |
| `deprecated` | an old spelling that still works |
| `generic-name` | a step is named after a kind of step |
| `loop-reference` | a path into a loop that doesn't mean what it looks like |
| `sibling-reference` | a step reads another that runs at the same time |
| `whole-step` | a text takes a whole step, not its value |
| `asks-again` | a question in a loop without a name, which begins again after a restart |
| `no-effect` | the setting does nothing here |
| `not-a-string` | YAML reads an argument as something other than text |
| `missing-merge-template` | a prompt that may be split can't be merged |
| `image-not-sent` | the adapter can't send the picture |
| `host-setting` | the document changes, or tries to change, a host setting |
| `other` | every other problem |

---

## Effect Types

### `prompt`

The atomic execution unit. Performs exactly one model invocation and writes a typed result to state.

**State output path:** `prime.<name>.value`

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"prompt"` | yes | — | |
| `name` | string | yes | — | Pattern `^[A-Za-z_][A-Za-z0-9_]*$`; `iter_<N>` reserved; `value`/`meta`/`input`/`prime`/`runtime` reserved |
| `template` | string or `{file: …}` | one-of | — | Mustache template; mutually exclusive with `messages`. Or `{file: <path>}` to load it from a file when the document loads, or `{file: {from: <state path>}, within: <dir>}` to read it when the effect dispatches — see [Prompt files](#prompt-files-file-path) |
| `messages` | array | one-of | — | Role-based messages; mutually exclusive with `template`. Sent as real conversation turns (a system message, then user/assistant turns) to adapters that take them — see [Generation options](#generation-options-messages-and-images) |
| `prompt_type` | string | no | `text` | `text`, `json`, `boolean`, `number`, `array`, `object`, `tool`. `boolean`/`number` parse the reply leniently (`Yes.`, `**TRUE**`, `42.`, `1e3` all read correctly; wrapping quotes/markdown/punctuation stripped first) and raise — rather than decoding to `null` — on a reply that still doesn't parse; `provider_fallbacks` (see below), when configured, is tried before `on_error`/`retries` apply. Raw reply kept on `meta.answer` |
| `schema` | object | no | — | JSON Schema for validating structured output |
| `description` | string | no | — | Human-readable description |
| `model` | string | no | — | Per-effect model override |
| `provider` | string | no | — | Per-effect provider override |
| `provider_fallbacks` | array | no | — | Ordered fallback providers. Tried on a dispatch failure *and* on a reply this effect can't use (an unreadable boolean/number, schema-invalid JSON) — either moves to the next provider before a retry is counted. Each attempt lands in `meta.fallback_attempts` with its own `tokens_sent`/`tokens_received`, a failed dispatch's own `error_code`/`http_status` (see below) when the provider reports them, and, for an unusable reply, a size-capped `raw_reply` and a `decode_failed`/`schema_invalid` status |
| `params` | object | no | — | Generation parameters. `temperature`, `max_tokens` and `stop` are mapped to each provider's own names; every other key goes to the provider unchanged (e.g. ollama `num_ctx`, OpenAI `top_p`) — see [Generation options](#generation-options-messages-and-images) |
| `timeout_ms` | integer or `{from, default}` | no | — | Per-attempt timeout in milliseconds, for the whole call, streamed or not, and rounded up to whole seconds. It is capped by the timeout that is set for whichever adapter that attempt actually dispatches to (`runtime.adapters.<name>.timeout_seconds` for *that* adapter — not necessarily the run default's, if `provider:`/`provider_fallbacks` sends the attempt elsewhere). `0` or absent: [the adapter's limit](#how-long-a-call-to-a-model-may-take). Or read it from state, `{from: <path>, default: <int>}`: see [`timeout_ms` from state](#timeout_ms-from-state) |
| `deterministic` | boolean | no | `false` | Temperature 0 unless `params.temperature` is set, plus a fixed seed on ollama and openai unless `params.seed` is set. Current Claude and OpenAI models take no temperature — see [Models that can't be made deterministic](#models-that-cant-be-made-deterministic) |
| `inputs` | object | no | — | Prompt-local key/value pairs for template rendering |
| `assets` | array | no | — | Images for a vision model: `[{kind: "image", ref: "path/to/img"}]`. `ref` is a Mustache template rendering to a local path or an `http(s)` URL. Other kinds are skipped with a warning |
| `retries` | object | no | — | `{max_attempts: N, backoff_ms: M}`. A dispatch failure retries only if classified retryable (429, 408, 5xx, a timeout, a dropped connection); 400/401/403/404/422 and a missing key fail the attempt loop immediately. A reply that came back but failed to decode/validate (see `provider_fallbacks` below) always retries, same as before classification existed. Wait is exponential backoff with jitter from `backoff_ms`, capped at 60s: `backoff_ms: 0` means no wait between attempts, and a missing `backoff_ms` is the default of 1000 ms; a provider's `Retry-After` header overrides the computed wait when the adapter can read one, parsed per RFC 9110 §10.2.3 on both engines (all-ASCII-digits means that many seconds; otherwise an HTTP-date — IMF-fixdate, or the obsolete RFC 850/asctime forms — minus now, floored at 0; anything else, including a sign, a fraction, `inf`/`nan` or an unparseable date, is ignored and the computed backoff applies instead). `meta.created_at` is the start of the first attempt, not reset on a retry, so a duration computed from it includes every attempt's backoff; `meta.retries_used` records how many it took, set on both a successful and a failed outcome alike, and is absent (not `0`) when the first attempt is also the last — the same rule a tool's and a `use` effect's `retries` use. Only the deciding attempt's chain survives into the top-level `meta.fallback_attempts`/`meta.error_code`/`meta.http_status` — an earlier attempt's own chain and classification are kept in `meta.attempts` instead, never left on the node's own top-level fields; see [Every attempt](#every-attempt-metaattempts) |
| `on_error` | string | no | `fail` | `fail`, `skip`, `continue` |
| `label` | string | no | — | Mustache template rendered when this effect starts, against the same context `template`/`messages` render against — see [Labelling an effect](#labelling-an-effect) |
| `group` | string | no | — | Joins a named concurrency-group slot (`runtime.concurrency_groups.<name>`) — see [Concurrency Limits](#concurrency-limits). Must name a group `runtime.concurrency_groups` defines; `cof check` rejects an unknown one. Held for the whole dispatch, retries included — but not decomposition's chunk fan-out (see [Complexity Configuration](./complexity-config.md)): decomposition runs before the slot is acquired, and the chunk prompts it generates do not inherit this effect's `group:` |
| `split` | object | no | — | `{enabled?: bool, budget_tokens?: int, max_parts?: int, separator?: string, merge?: {template: string}}` — the size trigger's per-effect overlay (see [Complexity Configuration](./complexity-config.md#splitting)). `budget_tokens` splits this effect even with `runtime.complexity.splitting.enabled: false`; `enabled: false` always opts it out. `merge.template` is required for any `prompt_type` other than `text` or an array (`array`, or `json` with an array schema), whose parts the runtime joins/concatenates natively |

When the rendered input exceeds its token budget, the runtime replaces the
single call with a deterministic fan-out — run through the exact same
validate/execute path a complexity-decomposed chunk plan does, merged back
at this effect's own path. The attempt lands at `meta.decomposition`, the
same key the score trigger (`runtime.complexity.decomposition`) uses,
distinguished by `trigger: "score"` or `"size"`: a size record carries
`{decomposed, trigger, estimated_tokens, budget, depth, max_depth, merge,
split: {path, kind, parts, sizes}, chunk_count, result_path, yaml, outcome,
reason, error}` and never has `plan`, `fallback_model` or `threshold`. See
[Complexity Configuration](./complexity-config.md#splitting) for the full
behaviour and failure semantics.

**Example — text output:**
```yaml
- type: prompt
  name: summarize
  template: "Summarize this article in one sentence: {{input.article_text}}"
```

**Example — JSON output with schema:**
```yaml
- type: prompt
  name: extract_items
  prompt_type: json
  schema:
    type: array
    items:
      type: string
  template: "Extract a JSON array of key items from: {{input.text}}"
```

**Example — role-based messages:**
```yaml
- type: prompt
  name: classify
  prompt_type: boolean
  messages:
    - role: system
      content: "You are a classifier. Reply with only true or false."
    - role: user
      content: "Is this text positive? {{input.text}}"
```

#### Generation options, messages and images

`params`, `deterministic`, `timeout_ms`, `messages` and `assets` reach the adapter on every call:

| | ollama | OpenAI-compatible family, `openai` | `anthropic` |
|---|---|---|---|
| `params.temperature` | `options.temperature` | `temperature` | `temperature` |
| `deterministic: true` temperature | `options.temperature: 0` | `temperature: 0`, left out for a model that refuses it | `temperature: 0`, left out for a model that refuses it |
| `params.max_tokens` | `options.num_predict` | `max_tokens` (`openai`: `max_completion_tokens`) | `max_tokens` (else the adapter's configured `max_tokens`, else 64000) |
| `params.stop` (string or list) | `options.stop` | `stop` | `stop_sequences` |
| any other `params` key | `options.<key>`; `format`, `keep_alive` and `think` go top level | request body | request body |
| `deterministic: true` seed | `options.seed: 0` | `openai` only: `seed: 0` | — |
| `messages` | `/api/chat` turns | `messages` turns | `system` field + turns |
| image assets | base64 `images` (local files only) | `image_url` parts (`data:` URL for a local file) | `image` blocks (base64 or `url`) |
| a failed response's `meta.error_code` | none for Ollama's flat `{"error": "..."}` body | the body's `error.code`, else `error.type`, each only when a non-empty string | `error.type` (no `code` field at all) |
| `meta.tokens_sent` | `prompt_eval_count`, no cache field | `usage.prompt_tokens`, which already includes the cache | `usage.input_tokens` plus `cache_read_input_tokens`/`cache_creation_input_tokens` when the response carries them |
| `meta.tokens_cached_in` / `tokens_cache_write` | not reported | `usage.prompt_tokens_details.cached_tokens` / not reported | `usage.cache_read_input_tokens` / `usage.cache_creation_input_tokens`, each only when present |

The Anthropic API wants a limit on every reply, so `anthropic` always sends one: `params.max_tokens`, else `runtime.adapters.anthropic.max_tokens` in config, else 64000. What a model thinks before it answers counts too. Every model that Anthropic's own API serves takes 64000. A retired model that only other clouds still have can take less (Claude Opus 4.1: 32000), and so can another server behind `base_url`. Such a server refuses the request, and the prompt's error shows its answer; set `max_tokens` in the config to what it takes. Leave `stream` on for a reply of many thousand tokens: a streamed one [goes on for as long as something comes](#how-long-a-call-to-a-model-may-take), and some networks drop a connection on which nothing comes for minutes.

A `tool` turn has no standalone form in the OpenAI-compatible or Anthropic APIs, so those adapters send it as a user turn prefixed `tool:`. Images go with the last user turn. Every other adapter (`litellm`, `replicate`, `watsonx`, `cyberdiner`, `pi`, `claude_code`, `host_claude`, and an out-of-tree adapter whose `generate()` has no `options` keyword) runs the prompt as before, with `messages` flattened into one `role: content` string, and records one warning naming what it ignored. `cof check` and run preflight warn when a prompt's image assets go to an adapter that cannot send images.

What lands in `meta` beyond the usual keys, each only when it has something to say:

- `meta.assets` — one `{kind, ref, media_type, size, sha256}` per local image (`{kind, ref}` for a URL). The image bytes never enter state.
- `meta.finish_reason` — the provider's stop reason (`stop`, `length`, `end_turn`, `max_tokens`, ...) when it reports one.
- `meta.citations` — the sources of the answer, one `{id, title, url, date, last_updated}` per source, from an adapter that searches the web (`perplexity`); an empty list when the reply names none. See [Perplexity](#perplexity-an-answer-with-its-sources).
- `meta.warnings` — a reply cut off at the length limit (`finish_reason` `length`/`max_tokens`/`max_output_tokens`) or because prompt and reply together fill the model's context window (`model_context_window_exceeded` from Anthropic, `model_length` from Mistral, where a higher `max_tokens` doesn't help: shorten the prompt, or use a model with a larger context; many other servers say `length` for both, so that warning names both remedies), options an adapter ignored, an asset kind no adapter sends, or a prompt with more than 1 MB of text, which few models read whole: it is sent all the same, and the warning says how large it is and which value in it is the largest, by its path (`the prompt has 65.2 MB of text, more than most models read; the largest value in it is prime.search.value, with 65.1 MB`).
- `meta.cost_usd` — the winning attempt's cost in US dollars, when its adapter reports one (`pi`, `claude_code`, `perplexity`). The run's `runtime.last_run.totals.cost_usd` sums it.
- `meta.prompt_sent` / `meta.prompt_sent_sha256` / `meta.prompt_chars` — the text sent (as `runtime.state.prompt_sent` leaves it), and its SHA-256 and length in characters; always present. See [Recording the prompt text](#recording-the-prompt-text-runtimestateprompt_sent).
- `meta.template_files` — one `{field, path, sha256, chars}` per `file: {from: ...}` source read at dispatch. See [Reading a prompt file at dispatch](#reading-a-prompt-file-at-dispatch-file-from-state-path).
- `meta.tokens_sent_total` / `meta.tokens_received_total` — every attempt this dispatch made, failed/retried/fallen-back-from included, summed across all of them; `meta.tokens_sent`/`meta.tokens_received` stay the winning attempt's own count, unchanged in meaning.
- `meta.tokens_cached_in` / `meta.tokens_cache_write` — input tokens the winning attempt's provider read from its own cache / wrote to it, right after `meta.tokens_received`. `meta.tokens_sent` already counts both either way — these are the separate breakdown. Each is set only when the provider's reply carried that count, even when it is 0; otherwise the key is absent, never `null`. Anthropic reports both when `cache_read_input_tokens`/`cache_creation_input_tokens` are in the response; OpenAI-compatible providers report only `tokens_cached_in` (`usage.prompt_tokens_details.cached_tokens`), never a write count; the agent CLIs (`pi`, `claude_code`) report both the same way the live tracker already does (`meta.live.tokens_cached_in`/`tokens_cache_write` on the `agent` tool, unchanged by this). `meta.tokens_cached_in_total` / `meta.tokens_cache_write_total` sum every attempt this dispatch made the same way `tokens_sent_total` does, present only when at least one attempt reported one; each failed/decoded `meta.fallback_attempts[]` entry carries its own copy of whichever of the two its own attempt reported.
- `meta.http_status` / `meta.error_code` — on a failed prompt only, from the attempt whose error ended the effect (the last entry of the final pass's `meta.fallback_attempts`): the failed response's HTTP status, and the provider's own error code (the body's `error.code` when that is a non-empty string, else `error.type`; see the adapter table above). Absent, never `null`, on success (a recovered fallback included), a template/render/decode/schema failure, a missing key, a timeout or connection failure, and an allowlist denial. Each failed `meta.fallback_attempts[]` entry carries its own copy of the two fields, after `tokens_sent`/`tokens_received`.

##### Models that can't be made deterministic

Some models refuse a request that sets a temperature. For those, the temperature 0 that `deterministic: true` adds is left out, the prompt runs, and `meta.warnings` says so: its replies can differ from run to run. A `temperature` that `params` sets is always sent, and the provider's refusal fails the prompt. `openai` still gets its fixed seed, which OpenAI calls best effort.

| Models | Temperature 0 is left out |
|---|---|
| Claude 4.7 and every later one | always |
| Claude Opus 4.6, Sonnet 4.6, Opus 4.5, Haiku 4.5 and older | only when `params` turns `thinking` on or sets `top_p` |
| `gpt-5.1`, `gpt-5.2`, `gpt-5.4` (and their `-mini`, `-nano`) | only when `params` sets a reasoning effort other than `none` |
| `gpt-5`, `gpt-5.5` and every later one | unless `params` sets `reasoning_effort: none`, which some of them don't support |
| OpenAI's `chat-latest` | always |

The rule goes by the model's name, so it also covers these models behind `openrouter` (`openai/gpt-6-luna`; there the effort can be `reasoning: {effort: none}` too). `litellm` sends no generation options at all, whatever the model.

**Example — an image to a local vision model:**
```yaml
- type: prompt
  name: regions
  provider: ollama
  model: qwen3.8:27b
  deterministic: true
  params: {max_tokens: 4096, keep_alive: 0, think: false}
  assets:
    - {kind: image, ref: "{{{input.run}}}/see/view.png"}
  prompt_type: json
  schema:
    type: object
    properties:
      regions: {type: array, items: {type: string}}
    required: [regions]
  template: "List the distinct regions of this image. Return ONLY a JSON object with \"regions\"."
```

A model that needs more than [ten minutes](#how-long-a-call-to-a-model-may-take) before its first word gets them from the config, `runtime.adapters.ollama.timeout_seconds: 1800`. Write `ref` with triple braces (`{{{...}}}`): double braces HTML-escape the value, which breaks a URL with `&` in its query string.

#### How long a call to a model may take

Without a setting, a limit is there only for a call that hangs:

- **A streamed reply**, which is the default for most adapters (the table below), goes on for as long as something comes. Only silence ends it: ten minutes before the first byte, because a model on your computer may have to be loaded first and some models think without a word, and five minutes after that. A comment or a `ping` from the server counts as something. `pi` and `claude_code` get half an hour of silence instead of five minutes: their programs print a line when they start and then nothing while the model thinks, which can take a quarter of an hour at the highest thinking level. Set `timeout_seconds` if yours needs more.
- **A reply that isn't streamed** gets ten minutes in all: every adapter with `stream: false`, and `litellm`, `watsonx`, `replicate` and `cyberdiner`. (`replicate`'s server itself waits no longer than a minute for the model.) For `pi` and `claude_code` with `stream: false` it is half an hour.

What you set limits the whole call instead, streamed or not: `runtime.adapters.<name>.timeout_seconds` in the config, for every call to that adapter, and a prompt's `timeout_ms`, for each of its attempts. With both, the shorter one holds. An adapter that a `provider:` names and that has no `timeout_seconds` of its own takes the one of the run's default adapter, if that is set.

The error says which limit it was and what to set, for example:

```
nothing more came for 5 minutes. To wait longer, set `runtime.adapters.ollama.timeout_seconds`: it limits the whole call instead.
the call took longer than the 60 seconds of the prompt's `timeout_ms`. Raise it to wait longer.
```

The attempt has failed then, and `retries` asks again. What had come of the reply isn't kept.

A question to a model in an `if`, a `while` or an `expect:`, and a planner's call, have the limits of a prompt without `timeout_ms`. The `expect:` of a tool has the tool's own: its `timeout_ms`, or `runtime.tools.timeout_seconds`.

#### Streaming adapters and a prompt's live progress

| adapter | protocol | exact input tokens | exact output tokens |
|---|---|---|---|
| `ollama` | `stream: true`, newline-delimited JSON; each line carries a `response` (or `message.content`) delta, and may also carry, before or alongside it, a `thinking` (or `message.thinking`) delta, the last one `done: true` with `prompt_eval_count`, `eval_count`, `done_reason` | at the end | at the end |
| the OpenAI-compatible family (`groq`, `openrouter`, ..., see the adapter table above), `openai` | `stream: true` plus `stream_options: {"include_usage": true}`, server-sent events; `choices[0].delta.content` per event, `usage` in the final event, `finish_reason` on the last choice; a server that reports thinking sends it under `choices[0].delta.reasoning_content`, or under `delta.reasoning` where a server renamed the same field — a delta carrying both with the same text counts once, as `reasoning_content` | at the end | at the end |
| `anthropic` | `stream: true`, server-sent events; `message_start` carries `usage.input_tokens`, `content_block_delta` the text (a `thinking` content block's own deltas are `thinking_delta`, never `text_delta`; its `signature_delta` and a `redacted_thinking` block carry no text at all), `message_delta` `usage.output_tokens` and `stop_reason` | at the start | at the end |
| `perplexity` | `stream: true`, server-sent events; `response.output_text.delta` carries the text, the last event (`response.completed` or `response.incomplete`) the usage, the sources and the status | at the end | at the end |
| `pi` | argv never changes (`--mode json` already prints one event per line); a `message_update` event's own `assistantMessageEvent` carries a `text_delta`/`thinking_delta` (pi's own event shape, not the Anthropic Messages API's), `message_end` the usage and final text | at the end | at the end |
| `claude_code` | `--output-format stream-json --verbose --include-partial-messages` (plain `--output-format json` with `stream: false`); `stream_event` events wrap a `text_delta`/`thinking_delta`, the terminal `result` event the usage and final text | at the end | at the end |
| `litellm`, `replicate`, `watsonx`, `cyberdiner`, `host_claude` | unchanged: one complete reply | — | — |
| `scripted` | a reply may carry `chunks: [...]`; each chunk is one delta | as the reply says | as the reply says |

Either way, the result is parsed from the complete output exactly as a non-streamed call's — the stream only ever feeds `meta.live`/`--events`' own `progress` line. A stream that ends before its own final event (`message_end`/the terminal `result` object) fails the attempt the same way an empty reply already does for a non-streaming adapter. `ollama`, the OpenAI-compatible family, `anthropic` and `perplexity` each read their own stream one line at a time; a line that is skipped by design (blank, a comment, an `event:` line, `[DONE]`) says nothing, but a line that isn't any of those and still fails to parse is reported rather than silently dropped — the reply still assembles from whatever did parse, and `meta.warnings` gains one entry naming the adapter, how many lines were skipped and a redacted excerpt of the first one.

Streaming is on by default wherever the table above says so; `runtime.adapters.<name>.stream: false` turns it off for one adapter (a server that misbehaves on a streaming request) and restores that adapter's old, non-streamed request body. `cof check` rejects a non-boolean value. A streamed reply is assembled from its deltas and then handled exactly like a non-streamed one: the text, `tokens_sent`, `tokens_received`, `finish_reason`, the warnings and the error texts are the same either way. A stream that drops or times out fails the attempt with the same classification a dropped or timed-out non-streamed call gets, and partial text is never recorded.

While a prompt effect's own attempt runs — streaming or not — its node carries `meta.live`, published through `Store.set` the same way the `agent` tool's own live progress is (above), removed once the attempt ends (success, failure or cancellation) so a finished node is byte-identical to one without this feature:

| key | meaning |
|---|---|
| `v` | schema version, `1` |
| `attempt` | this attempt's index, `0` for the first — counts every `(adapter, model)` this execution tries, retries included |
| `adapter`, `model` | what this attempt is talking to |
| `started_at`, `updated_at` | ISO timestamps |
| `streaming` | whether this adapter streams; `false` means only `tokens_sent_estimate` and the clock are live |
| `limit` | what ends this attempt's call when it takes too long. `{"first_byte_s": 600, "silence_s": 300}`: after so many seconds in which nothing comes, before the first byte and after it. Anything from the server or the adapter's program counts, a comment or a `ping` too, which `updated_at` doesn't show. `{"whole_s": 60, "set_by": "the prompt's `timeout_ms`"}`: so many seconds after the start, whatever comes; `set_by` names the setting, and is absent when nobody set one. The key is absent for an adapter that doesn't say when it ends a call (`scripted`, `host_claude`, one of your own without `reply_limit`) |
| `first_token_at` | when the first delta arrived, `null` before it |
| `tokens_sent` | the provider's own input count once it has reported one (Anthropic reports it at the start), else `null` |
| `tokens_sent_estimate` | `ceil(prompt_chars / 4)`, the complexity scorer's own estimate, always present |
| `tokens_received` | the provider's own output count once reported, else `null` |
| `tokens_received_estimate` | one per delta received so far — a running estimate, never the final figure; a thinking delta counts towards it exactly like a text one |
| `chars_received` | characters received so far — thinking and reply text counted together |
| `tokens_per_second` | `tokens_received_estimate` over the time since `first_token_at`, `null` until there have been at least two deltas and 500ms have passed since the first one (otherwise the figure is dividing by noise) |
| `phase` | `"thinking"` or `"writing"`, the kind of the latest delta — absent until the first delta of either kind. `pi`, `claude_code`, `ollama`, `anthropic`, `perplexity` and the OpenAI-compatible family all publish it (#856, #868); a server that sends no thinking field still gets a `phase`, reading `"writing"` from its first text delta |
| `phase_started_at` | when the current unbroken run of `phase` began — the first delta of either kind, or the first delta after `phase` last changed; present exactly when `phase` is, equal to `first_token_at` in the first phase |
| `thinking_chars` | characters of thinking text received so far — absent until the first thinking delta |
| `thinking_ms` | milliseconds spent in thinking phases that have *ended* — present exactly when `thinking_chars` is, `0` until the first thinking phase has ended |
| `text_tail` | the last 400 characters (Unicode code points, never a split multi-byte character or surrogate pair) of the reply text received so far — present for every streaming adapter once it has sent at least one text delta, absent before then (never `""`) |
| `thinking_tail` | the same, for thinking text — absent until the first thinking delta |

Both tails are live-only: they leave with the rest of `meta.live` once the attempt ends, never written to `--events`, `--out` or a log, and are otherwise the reply exactly as it arrives. A model that writes its thinking as tagged text inside the reply itself (a `<think>...</think>` block some servers put in `content`/`response` rather than in a separate field) is not a thinking delta either way: that text stays in `text_tail` and in the final `value`, exactly where it is today — only a protocol's own dedicated thinking field (the table above) is ever read as one.

While `phase` is `"thinking"`, the time thought so far is `thinking_ms` plus the time since `phase_started_at`; while it is `"writing"`, the time thought is `thinking_ms` and the time written in this stretch is the time since `phase_started_at`. `phase_started_at` and `thinking_ms` are live-only the same way the tails are, and present under the same conditions `phase`/`thinking_chars` already are.

Published once when the attempt starts, once on the first delta, then at most once a second, with a last write when the attempt ends that removes the key — the same cadence and signal safety the `agent` tool's own live publisher already has, reused as is. `--live-state`'s own coalescing applies on top. A retried attempt starts a fresh record, `attempt` one higher. A dry run writes nothing. See "Watching a Run" below for the matching `--events` `progress` line, whose own keys are unchanged by any of this.

#### Perplexity: an answer with its sources

`perplexity` calls Perplexity's [Agent API](https://docs.perplexity.ai/docs/agent-api/quickstart) (`POST <base_url>/v1/agent`), which searches the web, and records the sources of an answer in `meta.citations`:

```yaml
- type: prompt
  name: ask
  provider: perplexity
  model: sonar
  template: "What changed in the latest stable release of Rust?"
- type: prompt
  name: check
  template: "Does {{prime.ask.meta.citations.0.url}} belong to the Rust project?"
```

```json
"citations": [
  {"id": 1, "title": "Announcing Rust", "url": "https://blog.example/rust", "date": "2026-11-12", "last_updated": "2026-11-13"}
]
```

They are in the order of their `id`, and `[1]` or `[web:1]` in the text means the source with the id 1. `date` and `last_updated` are there when the service knows them. Whether the text has such marks depends on the model and the prompt: ask for them if you need them.

**The model decides whether to search.** An answer without a search is normal, and `meta.citations` is then an empty list, so a document can ask:

```yaml
- type: if
  name: searched
  if:
    mode: cel
    expr: "size(state.prime.ask.meta.citations) > 0"
  then: []
  else: []
```

`params: {tool_choice: required}` asks for a search every time.

**Models.** A name of Perplexity's Sonar API, which it no longer supports, goes on working. The Agent API refuses these names, so the request asks for what [Perplexity puts in their place](https://docs.perplexity.ai/docs/agent-api/migrate-from-sonar/how-to); `meta.model` keeps the name that you chose.

| `model` | The request asks for |
|---|---|
| `perplexity/sonar` (the default), `sonar` | `model: perplexity/sonar`, with the `web_search` tool |
| `sonar-pro` | `effort: fast` |
| `sonar-reasoning-pro` | `effort: low` |
| `sonar-deep-research` | `effort: high` |
| any other, such as `openai/gpt-6-luna` | that model, with the `web_search` tool |

An effort level brings a model, instructions and tools of Perplexity's choice. `high` searches from programs that the model writes, and such a reply may list no sources although it searched. An older version of the level lists them: `model: sonar-deep-research` with `params: {effort: high@2026-11-11.0}`.

**`params`.** `max_tokens` is sent as `max_output_tokens`. `stop` is ignored, with a warning: the Agent API has no such setting. These settings of the Sonar API move to where the Agent API takes them:

| `params` key | In the request |
|---|---|
| `search_domain_filter`, `search_recency_filter`, `search_after_date_filter`, `search_before_date_filter`, `last_updated_after_filter`, `last_updated_before_filter` | the same name under `filters` of the `web_search` tool |
| `num_search_results` | `max_results` of the `web_search` tool |
| `web_search_options.user_location` | `user_location` of the `web_search` tool |
| `reasoning_effort` | `reasoning.effort` |

Every other key goes into the request as written, `tools` too: a list of your own replaces the `web_search` tool, and nothing is moved into it. Under an effort level it adds to the level's own tools instead, so `sonar-pro`, `sonar-reasoning-pro` and `sonar-deep-research` search even with `tools: []`.

**Settings that the Agent API doesn't have.** The Sonar API's other settings have no field of the same meaning, and the Agent API probably refuses a request that has one, with a 400. Take them out of your document, or use what [Perplexity's guide](https://docs.perplexity.ai/docs/agent-api/migrate-from-sonar/how-to#parameter-reference) suggests:

| Sonar setting | Instead |
|---|---|
| `web_search_options.search_context_size` | `max_tokens` and `max_tokens_per_page` on a `web_search` tool of your own |
| `disable_search` | `tools: []` with `sonar` or another model, `max_tool_calls: 0` with an effort level |
| `search_mode` | domain filters and the prompt |
| `return_images` | the `image_search` tool |
| `return_related_questions` | ask for them in the prompt |
| `search_language_filter`, `return_videos`, `stream_mode` | nothing |

**`temperature`** may have no effect. An effort level brings OpenAI's reasoning models, and for such models the Agent API can ignore the setting without an error. So `deterministic: true`, which adds temperature 0, doesn't make the replies of `sonar-pro`, `sonar-reasoning-pro` or `sonar-deep-research` repeatable, and no warning says so.

**The rest of the record.** `meta.finish_reason` is the reply's status, `completed`, or the reason why it is incomplete, such as `max_output_tokens`. `meta.cost_usd` is the cost that the reply reports, searches included. `meta.tokens_cached_in` and `meta.tokens_cache_write` are set too. A `system` turn, a `tool` turn and images go as in the OpenAI-compatible family.

**The old address.** A `base_url` in your config is what `/v1/agent` is added to. One that leads to the Sonar API, or to a proxy that speaks OpenAI's form, doesn't work with this adapter any more. Use an adapter that speaks that form, under a name of your own:

```json
{"runtime": {"adapters": {
  "sonar_api": {
    "adapter": "openrouter",
    "base_url": "https://api.perplexity.ai",
    "api_key_env": "PERPLEXITY_API_KEY",
    "default_model": "sonar"
  }
}}}
```

`provider: sonar_api` then sends the requests that `perplexity` used to send, to `<base_url>/chat/completions`, and records no sources. See [Adapter aliases](#adapter-aliases).

#### Recording the prompt text (`runtime.state.prompt_sent`)

Every `prompt` effect records the text it sent in `meta.prompt_sent`, with no cap: a document that sends many large prompts keeps every one of them in its saved state (`--out`, `--live-state`, `--resume`, persistence). `runtime.state.prompt_sent` decides what that one field holds. Like `record_children`, it sits under `runtime.state`, so it applies however the document arrives (config, or the document's own `runtime:` block). A document's `runtime.state` block replaces the config's whole `state` block, so a host cannot impose `prompt_sent` on a document that sets any `runtime.state` key; a document that wants it together with `record_children` sets both.

| Value | `meta.prompt_sent` |
|-------|--------------------|
| `full` (default) | the whole text |
| `sha256` | `null` |
| `head:<N>` (N ≥ 1) | the first N characters, then the marker `\n[… <M> more characters not recorded]`, `<M>` being the number left out. A text of N characters or fewer is kept whole, with no marker |

```yaml
runtime:
  state:
    prompt_sent: sha256
```

In every mode, `full` included, two fields describe the whole text:

| Field | Meaning |
|-------|---------|
| `meta.prompt_sent_sha256` | the lowercase hex SHA-256 of the text's UTF-8 bytes |
| `meta.prompt_chars` | its length in Unicode code points |

For a `messages` prompt the setting applies to the flattened `role: content` form that `meta.prompt_sent` holds. Only the record changes: the text in memory is untouched, so what the adapter receives, retries, fallback, complexity scoring and token estimates behave exactly as before. The fields are written alongside `meta.prompt_sent`, whether the prompt succeeds, fails, runs under `on_error: continue`, or is a dry run; a retry's or fallback's attempt record never carries the prompt text. `cof check` rejects any other value, and `head:0`, naming `runtime.state.prompt_sent`.

Recorders read the effect's `meta`, so what they store follows the setting; the SQL recorders keep no prompt text at all and have no column for the two new fields.

#### Coding-agent CLI adapters: `pi` and `claude_code`

`pi` and `claude_code` run a coding-agent CLI headlessly for one completion, through the CLI's own login instead of an API key — a Claude subscription used through Claude Code, or pi with any provider it is logged in to (its `claude-bridge` provider uses Claude Code's login). The CLI's own tools are off and nothing is saved as a session:

| | `pi` | `claude_code` |
|---|---|---|
| Command | `pi -p --mode json --no-approve --no-tools --no-session [--model M] [--thinking T] @<prompt-file> "<instruction>"` (argv never changes with streaming) | `claude -p --output-format stream-json --verbose --include-partial-messages --tools "" --disable-slash-commands --strict-mcp-config --no-session-persistence [--model M] [--json-schema S]`; `stream: false` sends `--output-format json` instead |
| Prompt | a temporary file attached with `@` (pi reads no prompt from stdin) | stdin |
| `model:` | pi's `provider/id`, e.g. `claude-bridge/claude-sonnet-5-6` | a Claude Code model, e.g. `claude-sonnet-5-6` |
| `prompt_type: json` with a `schema` | the reply's text is decoded and validated as usual | `--json-schema`; the answer is Claude Code's `structured_output`, then validated as usual. Claude Code accepts only an object schema, so any other (`prompt_type: array`, say) is sent as `{"type": "object", "properties": {"value": <schema>}, "required": ["value"], "additionalProperties": false}` and the answer's `value` is taken |
| `meta.tokens_sent` / `tokens_received` | input tokens including cache reads and writes / output tokens, summed over the call's model turns | the same, from the result's `usage` |
| `meta.tokens_cached_in` / `tokens_cache_write` | `usage.cacheRead` / `usage.cacheWrite`, summed the same way, each present only when at least one turn's own usage reported it | `usage.cache_read_input_tokens` / `usage.cache_creation_input_tokens`, summed the same way |
| `meta.cost_usd` | `usage.cost`, summed | `total_cost_usd` |

`--tools ""` turns off only Claude Code's built-in tools, so `claude_code` also passes `--strict-mcp-config`: no MCP server starts, neither one from your Claude Code config nor a project `.mcp.json`. The prompt is only text, whoever wrote what is in it: one that starts with `/` runs none of your skills or commands, and an `@path` in it attaches no file (both adapters set `CLAUDE_CODE_DISABLE_ATTACHMENTS=1`, which pi passes on when it uses Claude Code itself; the adapter's own `env` can set it back). Each call runs in a fresh temporary directory, so no project's `AGENTS.md`/`CLAUDE.md` is read, and in its own process group: a timeout or a cancelled run (Ctrl-C, SIGTERM) stops the CLI and everything it started. A timeout is retried like any other; a CLI error is not, and fails the attempt with the CLI's own message — an auth failure (`Failed to authenticate. API Error: 401 ...`) or a CLI too old for the requested model (`... version X or newer is required`). `params`, `messages` turns and images are not sent: the prompt arrives flattened, with one warning naming what was ignored.

Both adapters stream by default, the same `runtime.adapters.<name>.stream: false` toggle every other streaming adapter has ("Streaming adapters and a prompt's live progress" above): `pi`'s own `message_update.assistantMessageEvent` and `claude_code`'s own `stream_event.event.delta` each carry a `text_delta` or a `thinking_delta` (every other `assistantMessageEvent`/SSE delta kind — a tool call's own delta, a `*_start`/`*_end`, Claude Code's own `signature_delta` — gives no delta), so these two also publish `meta.live.phase`/`thinking_chars`/`thinking_tail` alongside `text_tail`, the same way `ollama`, `anthropic` and the OpenAI-compatible family do from their own protocols' thinking fields (above). The result is parsed from the complete output exactly as today either way; a stream that ends before its own final event (pi's `message_end`, Claude Code's terminal `result`) fails the attempt the way an empty reply already does without streaming at all.

A `claude_code` prompt with a JSON schema answers by calling a structured-output tool rather than ever writing a `text_delta`: its own `input_json_delta` events (only these, only for this one call) carry the answer's JSON text, which counts as reply text the same as a `text_delta` would — `phase` becomes `"writing"` and `text_tail` is the JSON written so far; a schema whose top level isn't an object is sent wrapped (`claude_json_schema`), and the tail then shows that wrapped JSON as it is written.

The child gets the caller's environment minus the variables that make a CLI think it runs inside a parent session (`PI_SESSION_ID`, `PI_SESSION_FILE`, `PI_PANE_ARGS`, `PI_CODING_AGENT`, `PI_MODEL`, `PI_PROVIDER`, `PI_REASONING_LEVEL`, `CLAUDECODE`, `CLAUDE_CODE_ENTRYPOINT` — always removed) and minus `unset_env` (by default `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`, so the CLI uses its own login rather than a key that happens to be exported); `env` is applied last. Config, in `runtime.adapters.pi` / `runtime.adapters.claude_code`:

| Key | Default | Meaning |
|---|---|---|
| `binary` | `pi` / `claude` | The CLI to run: a name on `PATH` or a path. `cof check` and `cof doctor` report it as `binary:<name>` when it is missing |
| `default_model` | — (the CLI's own default) | Used when nobody chose a model: no `model:` in the document, no `--model`, no profile's, and no top-level `default_model` in config. A model chosen there goes to this CLI too, so it has to be one the CLI knows |
| `thinking` | — (pi's default) | `pi` only: the thinking level, `off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`, for a model that names none itself. A level behind the model's name counts before this: `anthropic/claude-opus-5-6:low`, in a document or after `--model` |
| `stream` | `true` | Whether this call streams its reply (above) — `pi`'s own argv never changes either way; `claude_code` sends plain `--output-format json` when `false` |
| `timeout_seconds` | — ([the limits of every call](#how-long-a-call-to-a-model-may-take)) | Limits the whole call. A CLI retries a failing request on its own before it gives up, which can take minutes |
| `unset_env` | `["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]` | Variables removed from the CLI's environment; replaces the default list (`[]` keeps both) |
| `extra_args` | `[]` | Extra CLI arguments, added before the prompt (`pi`) or last (`claude_code`) |
| `env` | `{}` | Variables set in the CLI's environment, after the always-removed variables and `unset_env` are taken out, so a variable named in both `unset_env` and `env` gets the `env` value. Values are strings; a leading `~/` is the home directory, nothing else is expanded. Only that CLI's child process sees them. The values never appear in saved state, events, logs, error messages or `cof doctor` output (see [Adapter aliases](#adapter-aliases)) |

##### Adapter aliases

A config can give an adapter a name of its own, with settings of its own: a different `base_url`, timeout, or (for `pi`/`claude_code`) a different CLI login or profile. A `prompt` effect has no such settings of its own, so this is how several variants of one adapter coexist in one run — several local OpenAI-compatible endpoints, say, or two CLI logins. Define it where adapter settings already live, `runtime.adapters`:

```json
{"runtime": {"adapters": {
  "claude_alt": {
    "adapter": "claude_code",
    "env": {"CLAUDE_CONFIG_DIR": "~/.claude-alt"},
    "timeout_seconds": 1800
  },
  "local_a": {
    "adapter": "lmstudio",
    "base_url": "http://127.0.0.1:8765/v1"
  }
}}}
```

- **The target.** `adapter` names any adapter `cof list --extensions` shows, except `host_claude` (supplied at run time by `circuitry-mcp`, never built from config) — normalised with `.strip().lower()`. Every other key is one of the target's own settings (`base_url`, `default_model`, `timeout_seconds`, `stream`, and the target's specific keys — `max_tokens`, `api_key_env` (every keyed adapter), `endpoint`/`api_version`, `account_id`, `api_base`, `replies_file`, cyberdiner's own keys, and the CLI keys above: `binary`, `thinking` for `pi`, `unset_env`, `extra_args`, `env`). An alias starts from nothing: it does not inherit the target's own `runtime.adapters.<target>` entry, and it never changes that entry or another alias's. Keys the target doesn't read are ignored, exactly as on the target's own block.
- **Credentials.** An alias uses its target's credential by default: an alias of `groq` reads `GROQ_API_KEY`. A keyless target (`lmstudio`, `vllm`, `llamacpp`) needs none — several local OpenAI-compatible endpoints in one config need no key at all between them. Any keyed adapter, built-in or alias, accepts its own `api_key_env`, naming the environment variable to read the key from in place of the target's default — so two aliases of the same provider, or two endpoints behind different gateways, can each use their own key in one config. A keyless OpenAI-compatible target (`lmstudio`, `vllm`, `llamacpp`, ...) sends `Authorization: Bearer <value>` once `api_key_env` is set. `api_key_env` must be a string matching `[A-Za-z_][A-Za-z0-9_]*`; a target that doesn't always need a key (a self-hosted OpenAI-compatible one) also accepts the empty string (an explicit "no key", the default for a keyless target); a target that always sends one (`openai`, `anthropic`, `replicate`, `watsonx`, `azure-openai`) rejects `""` too. Anything else is a config error, listed the same way a broken alias is. The named variable is reported by preflight (`missing ['env:<NAME>']`) and masked like any other credential — it never appears in state, events, errors or preflight text.
- **`api_key_env` is config-only.** Only `runtime.adapters.<name>.api_key_env` from config (user config, or a trusted project config) is honoured. An orchestration document's own attempt to set it — on an alias or a built-in adapter's block — is always ignored, with the warning `runtime.adapters.<name>.api_key_env from <document> ignored: only config chooses which environment variable an adapter's key comes from`; unlike the alias-retarget rule below, this holds whether or not `enabled_adapters` is set. See [the threat model](./threat-model.md) for why: a document run by path can already set `base_url`, and choosing `api_key_env` too would let it point an adapter's Bearer header at any variable in the host's environment, not just that provider's own key.
- **Selecting it.** Anywhere an effect can name an adapter: `provider: claude_alt`, `provider: "claude_alt:claude-sonnet-5-6"`, `provider_fallbacks`, a document's `adapter:`, `default_adapter`, and a profile's `adapter:`/`provider:` overrides. `meta.adapter` and `fallback_attempts[].adapter` record the alias's own name. `enabled_adapters` lists an alias by its own name, like any adapter.
- **The name it reports.** Warnings, the preflight label (`adapter:<alias>`, carrying the target's `check()` result, e.g. `missing ['env:GROQ_API_KEY']`), and `effective_settings.sources["adapters.<alias>.timeout_seconds"]` all name the alias. A hint that tells you which config key to set names the alias's own block (ollama's unreachable hint becomes `runtime.adapters.<alias>.base_url`). The wire-protocol label in a request failure stays the target's (`OpenAI-compatible request failed …`). A built-in adapter sees no change. For `pi`/`claude_code` specifically, the child's environment is, in order: the caller's environment, minus the always-removed parent-session variables, minus the alias's `unset_env`, then its `env`. Two aliases in one run each give their own child its own `env`; cof's own environment is never changed.
- **Errors.** A config error names the alias, and never shows an `env` value:

  | Condition | Text |
  |---|---|
  | Unknown or non-string target | `runtime.adapters.<alias>.adapter must name a built-in adapter, got <repr>` |
  | Target is itself an alias | same text, plus `, which is itself an alias` |
  | Target `host_claude` | `runtime.adapters.<alias>.adapter cannot be 'host_claude': it is supplied at run time by circuitry-mcp, never built from config` |
  | Alias named like a built-in adapter (any name `cof list --extensions` shows) | `runtime.adapters.<name>.adapter is set, but '<name>' is a built-in adapter; an alias needs a name of its own` |
  | `env`/`unset_env`/`extra_args` (CLI targets) | not a mapping, a non-string value, or a variable name that does not match `[A-Za-z_][A-Za-z0-9_]*` |
  | A malformed setting the target's own builder rejects (e.g. `max_tokens: "x"`) | the builder's own message, prefixed `runtime.adapters.<alias>: ` unless it already names the alias's own block (the `env`/`unset_env`/`extra_args` errors above always do) |

  A name that sets no `adapter` is not an alias, whatever else it sets.
- **Validated up front.** Every alias in the run's merged runtime (config plus a by-path document's) is built up front, whether or not the document uses it. `cof check` lists one error per broken alias, in name order, even with `--skip-preflight`. `cof run` fails before the first effect with an `Invalid adapter aliases:` block, one line per broken alias, and leaves `--out` alone like any other configuration error. Preflight never sees an invalid alias; `cof doctor` is unchanged (one row per alias). An `api_key_env` is checked the same way, for every adapter entry, built-in or alias, in name order, whether or not any effect selects it: a malformed one on an *alias's own* block fails while the alias itself is being built, so it already appears under `Invalid adapter aliases:` (building the alias raises the identical text below); a malformed one on a *built-in* adapter's own block has no such build step of its own, so it surfaces under a separate `Invalid adapter api_key_env:` block instead, with the text `runtime.adapters.<name>.api_key_env must be an environment variable name, got <repr>`. Either way the text names whichever block actually set it, never twice.
- **`cof check` and `cof doctor`** check the alias's own dependencies — binary and login for `pi`/`claude_code`, credential env var otherwise — reported under the alias's own name.
- **Secrecy.** `env` values are blanked in the `runtime.effective_settings` snapshot of the saved state (the variable names stay) and appear in no event, log, error message or "Applied host settings" line (which lists key paths, such as `runtime.adapters.claude_alt.env`, never values). Treat `env` as host configuration all the same: put a secret in a file the CLI reads, not in a value that config.json holds.
- **Trust.** An alias is adapter configuration, so the trust boundary is unchanged. A document run by path may define aliases in its `runtime.adapters`, and they are listed in "Applied host settings"; a limited document's `runtime.adapters` is ignored, so an effect of it that names an alias only that document defines fails as an unknown adapter. With `enabled_adapters` set, though, a document — trusted or not — can no longer define or retarget an adapter alias at all: its own `runtime.adapters.<name>.adapter` key is ignored, with the warning `runtime.adapters.<name>.adapter from <document> ignored: with enabled_adapters set, only config defines adapter aliases`; other keys in the same block (a `base_url` override, say) still apply. Without `enabled_adapters`, a document keeps the power described above.

<a id="optional-adapters"></a>
**`on_error` and preflight — optional adapters:** `cof check`/`cof run` walk every `adapter`/`provider` an orchestration references and check its credentials before anything runs (`check()`, see the plugins pages). By default that's a **hard** dependency: a missing credential fails preflight for the whole file, even if only one effect needs it. Set `on_error: skip` (or `continue`) on every `prompt` effect that uses a given adapter and preflight reclassifies it as **soft** — a missing credential downgrades to a warning and the run proceeds. The warning says what each of those effects does: one whose later attempts (the run's own adapter behind its `provider:`, then its `provider_fallbacks`) include an adapter preflight did not find unavailable falls back to the first such adapter (`adapter 'anthropic' unavailable; effects ['headline'] will fall back to 'scripted'`), and one with no attempt left skips, leaving its `value` as `null` (`effects ['headline'] will skip`). Preflight checks the adapters a document names; the config's `default_adapter` and a `--adapter` it does not name count as available. An adapter a prompt reaches only after an attempt on an adapter preflight did not find unavailable is a **spare** for that prompt: the earlier attempt answers first, so a spare never makes the adapter a dependency, whatever the prompt's `on_error`, and the warning lists the prompt as losing it as a fallback (`adapter 'openai' unavailable; effects ['headline'] lose it as a fallback`). An adapter that is a prompt's first attempt, or that comes after only unavailable attempts, is a dependency of that prompt as above. One warning names every group an adapter has, in the order fall back, skip, lose it as a fallback, joined with `; `. An adapter is soft only when *every* effect that depends on it tolerates failure; one effect without `on_error` handling makes the whole adapter a hard dependency again, and preflight's error names that effect specifically. This looks at each `prompt` effect's own `on_error`, not an enclosing `dynamic`/`loop`/`if` container's — a `prompt` effect nested in a container that tolerates failure still needs its own `on_error: skip`/`continue` to be classified as soft. `cof run --skip-preflight` bypasses preflight entirely (hard and soft alike) — unrelated to this classification.

---

### `dynamic`

A named container that executes child effects sequentially (`chain`) or in parallel (`tree`). Groups related effects and records aggregated metadata.

**State output path:** `prime.<name>.<child_name>.value`

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"dynamic"` | yes | — | |
| `name` | string | yes | — | Name pattern; must be unique among siblings |
| `flow` | string | no | `chain` | `chain` or `tree`. See [Deprecated spellings](#deprecated-spellings) |
| `effects` | array | yes | — | Non-empty list of child effects |
| `description` | string | no | — | |
| `max_concurrency` | integer | no | unbounded (every child at once) | Max parallel workers when `flow: tree`. No meaning on `flow: chain`, which always runs one child at a time. |
| `stop_on_error` | boolean | no | `false` | `flow: tree` only. `true` cancels every child that has not started yet as soon as one fails; a child already running cannot be cancelled, finishes on its own, and its failure (if any) is not added to the dynamic's `meta.error` — only the triggering failure is. A cancelled child leaves no node and fires no hooks. No effect on `flow: chain`, where a failing child already stops the ones after it. |
| `on_error` | string | no | `fail` | `fail`, `skip`, `continue` — same meaning as on a leaf effect (see [Errors](guidebook/06-errors.md)): governs whether a failure anywhere inside this dynamic propagates to *its own* parent (`fail`) or is recorded on this dynamic's own `meta.error` and swallowed there, letting the parent continue (`skip`/`continue`, the same degradation for both). |
| `label` | string | no | — | Mustache template rendered when this dynamic starts, against the same context its own children see — see [Labelling an effect](#labelling-an-effect) |
| `resume` | string | no | `continue` | `continue` or `restart`: what [`cof run --resume`](#resume-restart) does with this dynamic when its saved node did not finish without error. `continue` goes on at its first unfinished effect; `restart` runs it from its first effect in a fresh state, `finally` as usual. A finished one is skipped either way. Only `dynamic` and `use` take this key. |
| `labels` | object | no | — | Arbitrary metadata annotations, recorded on `meta.labels` |
| `finally` | array | no | — | Cleanup effects. Runs after `effects` completes — success, failure, or a best-effort run on Ctrl-C/SIGTERM/cancellation — always sequentially, regardless of this dynamic's own `flow`; a failing `finally` effect stops the ones listed after it in the same `finally:`, the same way a failing body effect stops the rest of `effects`. Sees state exactly as the body left it (e.g. a started server's own output) — a `finally` effect writes into this dynamic's own node the same way a body effect does (there is no separate `finally` namespace), so it cannot share a name with one of `effects`' own. The original failure (if any) still propagates after `finally` runs — a `finally` failure never hides it, it is added as `meta.finally_error`. On an otherwise-successful run, a `finally` failure fails this dynamic too, unless that `finally` effect has its own `on_error: continue`/`skip`. The first Ctrl-C/SIGTERM/SIGHUP to arrive while a `finally` effect is itself running does not cut it short — see [Resuming a Run](#resuming-a-run-cof-run---resume) below; that holds even when this dynamic's own body already failed and `on_error: continue`/`skip` absorbed that failure, and nothing runs after this dynamic — the run still ends interrupted, never `ok: true`, and the same holds if some other container further up (a `use`, a `dynamic` with no `finally:` of its own, a loop with `on_error: break` or `continue`) is the one whose own `on_error` would otherwise absorb it instead. Also legal at the document root; nowhere else. |

**Flow semantics:**
- `chain` — sequential: each effect executes after the previous, and sees all prior outputs in state
- `tree` — parallel: all effects execute concurrently against the same input snapshot; none see each other's outputs. Each branch reports `on_effect_start` / `on_effect_complete` from its own worker thread as it dispatches and lands — `cof run --events <file>` streams both live, and `--live-state` shows a still-running branch's own node the same way it shows a running chain leaf, within the mirror's usual coalescing interval.

**Example — chain (sequential pipeline):**
```yaml
- type: dynamic
  name: pipeline
  flow: chain
  effects:
    - type: prompt
      name: outline
      template: "Outline an essay on: {{input.topic}}"
    - type: prompt
      name: draft
      template: "Write the essay based on this outline:\n{{prime.pipeline.outline.value}}"
```

**Example — tree (parallel analysis):**
```yaml
- type: dynamic
  name: analysis
  flow: tree
  effects:
    - type: prompt
      name: summary
      template: "Summarize: {{input.text}}"
    - type: prompt
      name: sentiment
      prompt_type: boolean
      template: "Is this text positive? {{input.text}}"
```

**Example — `finally` cleanup (a server always stopped, win or lose):**
```yaml
- type: dynamic
  name: with_comfy_server
  effects:
    - type: tool
      name: start_server
      provider: shell
      params: {command: launchctl, allowed_commands: [launchctl], args: [submit, -l, com.example.comfyui, --, /usr/bin/env, python, main.py]}
    - type: tool
      name: generate_image
      provider: comfyui
      prompt: "{{input.prompt}}"
      model: flux1-dev-fp8.safetensors
  finally:
    - type: tool
      name: stop_server
      provider: shell
      params: {command: launchctl, allowed_commands: [launchctl], allow_nonzero: true, args: [remove, com.example.comfyui]}
```
Before `finally` existed, the only way to guarantee `stop_server` always ran was to mark `generate_image` itself `on_error: continue` — which also meant a real failure there no longer stopped the run. `finally` separates the two concerns: `generate_image` keeps `on_error: fail` (the default), and `stop_server` still runs either way.

**Example — a background server the run starts itself (`service`):** the `service` tool starts a long-running process in its own process group, waits until it is ready, and records that it owns it; `action: stop` stops that process group and nothing else. A service outlives the run unless something stops it, so the stop goes in `finally:` — there is no separate end-of-run hook:
```yaml
- type: dynamic
  name: with_web
  effects:
    - type: tool
      name: start_web
      provider: service
      params:
        action: start
        name: web
        command: [python3, -m, http.server, "8000", --bind, 127.0.0.1]
        ports: [8000]
        ready: "http://127.0.0.1:8000/"
    - type: tool
      name: page
      provider: http
      params: {url: "http://127.0.0.1:8000/"}
  finally:
    - type: tool
      name: stop_web
      provider: service
      params: {action: stop, name: web}
```
`start` refuses a port held by a process it did not start (reporting its pid, command and working directory, and never signalling it), and fails with the tail of the log if the process exits before it is ready. `stop` sends SIGTERM to the group, then SIGKILL to whatever is left after `grace_ms`, and waits for the ports to be free. An `https://` readiness URL is checked with certificate verification off, for local dev certificates. See [`service` tool](./plugins/service.md) for every param, the ownership record and its state directory.

---

### `if`

Evaluates a condition against state and executes exactly one branch (`then` or `else`). Non-selected branches produce no effects. Name is optional — a named `if` records decision metadata to state.

**State output path (named):** `prime.<name>.<branch_effect_name>.value`

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"if"` | yes | — | `"conditional"` also parses; see [Deprecated spellings](#deprecated-spellings) |
| `name` | string | no | — | Optional; enables state recording of the decision |
| `if` | object | yes | — | Condition definition |
| `if.mode` | string | yes | — | `model`, `cel` or `decision` |
| `if.template` | string | model only | — | LLM evaluates and returns boolean. The runtime wraps it and appends `Answer (yes/no):`, so phrase the ask as yes/no. Reply parsed leniently — `Yes.`, `yes, because …`, `**TRUE**`, `Y` parse as true, `No.`/`false!`/`N` as false (wrapping quotes/markdown/punctuation stripped first); an answer that still doesn't parse raises rather than defaulting to false, so `on_error` applies. Raw reply recorded on `meta.answer` (plus `meta.adapter`/`meta.model`/`meta.tokens_sent`/`meta.tokens_received`, and `meta.tokens_cached_in`/`meta.tokens_cache_write` when the reply carries them) |
| `if.expr` | string | cel only | — | CEL expression; must use `state.prime.<name>.value` prefix |
| `if.strict` | bool | no | `false` | cel only. When true, an unset `state.` path whose read decides the result raises instead of making the expression `False` |
| `if.model` | string | decision only | — | The decision model to ask, by the name the server at `runtime.plugins.systemone` knows it by |
| `if.question` | string | decision only | — | Mustache template: a yes/no question, or a statement to judge. Phrase it so that *yes* means `then` |
| `if.state` | any | decision only | — | What the question is about: any JSON value, with `{from: <path>}` references and templates in it like a tool's `params` (`{{x}}` doesn't HTML-escape here, and there is no `{{> name}}`). The node doesn't record it |
| `if.threshold` | number | no | `0.5` | decision only. The condition is true when the probability of *yes* is at least this |
| `if.criteria` | object | no | — | decision only. What a yes and a no mean, for a question whose boundary is subtle: `"true"` and `"false"`, each a Mustache template |
| `then` | array | yes | — | Effects when condition is true |
| `else` | array | no | `[]` | Effects when condition is false |
| `threshold` | number | no | `0.5` | Deprecated, no effect: the built-in evaluator is a categorical yes/no with no confidence to cut. Still recorded on `meta.threshold`; `cof check` warns when set. With `mode: decision` it is an error here: that mode's own `threshold` goes inside `if`. |
| `on_error` | string | no | `fail` | `fail`, `continue`, `skip` |
| `label` | string | no | — | Mustache template rendered when this decision starts, against the same context the condition itself evaluates against — see [Labelling an effect](#labelling-an-effect) |
| `labels` | object | no | — | Arbitrary metadata annotations, recorded on `meta.labels` (named only — an unnamed `if` has no node to carry it) |

**`--events`.** Right after the condition evaluates, the stream gets one `decision` line naming the branch it took and the values (or model answer) that decided it — named or not. See [Watching a Run](#watching-a-run-cof-run---events) below.

**CEL mode example:**
```yaml
- type: if
  name: check_role
  if:
    mode: cel
    expr: "state.prime.get_role.value == 'admin'"
  then:
    - type: prompt
      name: response
      template: "Admin dashboard: {{prime.get_role.value}}"
  else:
    - type: prompt
      name: response
      template: "User view: {{prime.get_role.value}}"
```

**Model mode example:**
```yaml
- type: if
  name: quality_gate
  if:
    mode: model
    template: "Is this output high quality? Answer yes or no.\n\n{{prime.draft.value}}"
  then:
    - type: prompt
      name: result
      template: "Approved: {{prime.draft.value}}"
  else:
    - type: prompt
      name: result
      template: "Rejected — rewrite: {{prime.draft.value}}"
```

**Decision mode example:**
```yaml
- type: if
  name: urgent
  if:
    mode: decision
    model: jev-latest
    question: "Does this message need an answer today?"
    state: {from: input.message}
    threshold: 0.7
  then:
    - type: prompt
      name: result
      template: "Write a one-line alert for the person on call: {{input.message}}"
  else:
    - type: prompt
      name: result
      template: "Draft a reply for tomorrow: {{input.message}}"
```

A decision model answers the question with the probability that the answer is yes. The call is one `noul` question of the [`systemone` tool](./plugins/systemone.md): the same request, host settings (`runtime.plugins.systemone`), limits and checks on the answer, with no retry and the timeout of the run's model calls (its adapter's `timeout_seconds`, or 120 seconds when none is set), not `runtime.tools.timeout_seconds`. It uses no adapter. The node records `meta.probability`, `meta.threshold`, `meta.model` (the name the server reports) and the tokens. A call that fails, and an answer that is no probability, raise, so `on_error` applies; `meta.probability` is then `null`. It counts as using the `systemone` tool for a server's tool allowlist, [capability consent](./threat-model.md) and what a generated document may use.

> **Note:** Use the same `name` for inner effects in both `then` and `else` branches so that state paths are deterministic regardless of which branch executes.

---

### `loop`

Repeats a `body` of effects for each element of a collection (`each`) or while a condition holds (`while`). Name is optional.

**State output paths (named each loop):**
- Per-iteration: `prime.<name>.iter_0.<body_effect>.value`, `prime.<name>.iter_1.<body_effect>.value`, ...
- Final pass (after the loop completes): `prime.<name>.last.<body_effect>.value` — the last *completed* iteration's node, same shape as `iter_<N>`. A pass that errored under `on_error: continue`/`break` is skipped in favor of the last one that finished; a zero-iteration loop writes no `last` key. Saved state writes it as a reference, `"last": {"$ref": "iter_<N>"}` — see [Loop Iteration Paths](#loop-iteration-paths).
- Aggregated (when `collect` is set): `prime.<name>.collected.value` — array of every iteration's collected effect value, in pass order. A pass that failed under `on_error: break`/`continue` is left out entirely (not a `null` placeholder), and its index is listed on `prime.<name>.meta.failed_passes`. In a run that begins with a saved state, that list has only the passes that failed in this run, and those that `--from` kept.
- From *inside* the body: `prime.<body_effect>.value` — the current pass. See [Referencing a sibling within an iteration](#referencing-a-sibling-within-an-iteration).
- From *inside* the body, the **previous** completed pass: `prime.<name>.prev.<body_effect>.value` (and `.meta`) — chain flow only (`each` and `while`); absent on the first pass, so a template renders it empty and CEL's `has()` reads false. A `flow: tree` body referencing it is a `cof check` error: tree passes run in parallel, so there is no previous one.
- While the loop runs: `prime.<name>.meta.progress` = `{done, total, elapsed_s, eta_s}`. `total` is the collection length for `each` (chain or tree flow alike) and `max_iterations` (or `null` when uncapped) for `while`. `eta_s` is the average pass time so far times the remaining passes — `null` before the first pass completes, or whenever `total` itself is unknown. Published the same way the rest of a running loop's state is (see #299/#291 above): as each pass finishes, not only once the loop ends. A pass of a `flow: tree` loop that reads its own loop's `meta` gets it as it was when that pass began (in `cof`).
- With `each`: `prime.<name>.meta.item_digests`, a digest of the item of each pass that has begun (`null` for the others). With `flow: tree`, also `prime.<name>.meta.finished_passes`, the numbers of the passes that have ended well so far, in ascending order. [`--resume`](#resuming-a-run-cof-run---resume) goes on with them.
- Termination: `prime.<name>.value.termination.reason` — see [Loop termination](#loop-termination) below.

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"loop"` | yes | — | |
| `name` | string | no | — | Optional; enables wrapper metadata recording and `collect` |
| `collect` | string | no | — | Name of a body effect; aggregates its `.value` across all iterations into `prime.<name>.collected.value`. Requires a named loop — `cof check` rejects `collect` on an unnamed loop, naming the fix (give the loop a `name`). |
| `flow` | `"chain"` \| `"tree"` | no | `chain` | `chain` = sequential (default). `tree` = all `each` iterations run in parallel via `ThreadPoolExecutor`. `while` loops always run sequentially. |
| `max_concurrency` | integer | no | `min(32, cpu_count + 4)` | Max parallel workers when `flow: tree` — `ThreadPoolExecutor`'s own default, not "every iteration at once": `each.in` has no default bound on collection size (see `max_iterations` below), unlike a `dynamic` tree's fixed, author-declared effect list, so an unset `max_concurrency` here is deliberately capped rather than spawning one thread per item. |
| `body` | array | yes | — | Non-empty list of effects to execute per iteration |
| `each` | object | one-of | — | Collection iteration; mutually exclusive with `while`. A loop with neither or both is an error |
| `each.in` | string | yes (each) | — | Root-relative state path to a JSON array — `input.`/`prime.`/`runtime.`-rooted, or a binding of an enclosing loop (`each.as`), e.g. `s.crops` inside a loop whose `each.as` is `s`. `input.*` is a first-class source; the array need not come from a `prompt_type: json` effect. `state.`-prefixed spellings and bare keys that name no binding in scope are hard errors here (`state.` is a CEL-only binding). |
| `each.as` | string | no | `item` | Variable name for current element in body templates *and* in `mode: cel` expressions inside this loop's own body — see [CEL Expressions](#cel-expressions) |
| `each.truncate` | bool | no | `false` | `false`: a collection longer than `max_iterations` fails the loop at start (see [Loop termination](#loop-termination)). `true`: process only the first `max_iterations` elements and record `termination: max_iterations_reached` plus `unvisited` instead. |
| `while` | object | one-of | — | Continuation condition; mutually exclusive with `each` |
| `while.mode` | string | yes (while) | — | `model`, `cel` or `decision` |
| `while.template` | string | model only | — | LLM returns boolean for continuation decision. The runtime wraps it and appends `If the condition is true, answer yes: the loop runs again. If it is not true, answer no: the loop ends. Answer (yes/no):`, so phrase the ask as a yes/no question whose *yes* means another pass. Parsed the same lenient way as `if.template`; raw reply recorded on `meta.answer` (plus `meta.adapter`/`meta.model`, `meta.tokens_sent`/`meta.tokens_received` for the last check and `meta.tokens_sent_total`/`meta.tokens_received_total` summed across every check this loop made, each with its own `tokens_cached_in`/`tokens_cache_write` pair when a check's reply carries them) on each check |
| `while.expr` | string | cel only | — | CEL expression against state |
| `while.strict` | bool | no | `false` | cel only. When true, an unset `state.` path whose read decides the result raises instead of making the expression `False` |
| `while.model`, `while.question`, `while.state`, `while.threshold`, `while.criteria` | | decision only | | As the same fields of [`if`](#if); *yes* means another pass. The node keeps the last check's `meta.probability` and tokens, and `meta.tokens_sent_total`/`meta.tokens_received_total` over every check |
| `max_iterations` | integer | no | — (no cap) | Hard cap on iterations. Unset means the loop runs until its collection is exhausted (`each`) or its condition is false (`while`). For `each`, when set, the collection must not be longer than it unless `each.truncate: true` is set — see [Loop termination](#loop-termination). |
| `min_iterations` | integer | no | `0` | Minimum iterations to run before the condition is checked at all. A forced pass does not evaluate the condition and discard the answer — it never evaluates it. `while` loops only; on an `each` loop it has no effect and `cof check` warns. |
| `on_error` | string | no | `fail` | `fail`, `break`, `continue`. With `flow: tree` every pass is already running, so `break` and `continue` both let the others finish and leave out the failed ones, and `fail` raises the failure of the lowest pass |
| `label` | string | no | — | Mustache template rendered at the start of *every pass*, against that pass's own bindings (`each.as`, `iter.index`) — names the pass, not the loop; the loop's own `start` line carries no label of its own. See [Labelling an effect](#labelling-an-effect) |
| `labels` | object | no | — | Arbitrary metadata annotations, recorded on `meta.labels` (named only — an unnamed loop has no node to carry it) |

**`--events`.** Right after each `while` check (never for an `each` loop, which has no condition to decide), the stream gets one `decision` line naming whether the loop continues and the values (or model answer) that decided it — named or not. A pass `min_iterations` forces without consulting the condition writes no line. See [Watching a Run](#watching-a-run-cof-run---events) below.

**Each loop example:**
```yaml
- type: prompt
  name: items
  prompt_type: json
  schema:
    type: array
    items:
      type: string
  template: "List 3 topics about {{input.subject}} as a JSON array."

- type: loop
  name: explain
  each:
    in: prime.items.value
    as: topic
  body:
    - type: prompt
      name: summary
      template: "Explain {{topic}} in one sentence."
```

**Each loop with `collect` example** — aggregates every `summary` output into one array at `prime.explain.collected.value`:
```yaml
- type: loop
  name: explain
  collect: summary
  each:
    in: prime.items.value
    as: topic
  body:
    - type: prompt
      name: summary
      template: "Explain {{topic}} in one sentence."

# prime.explain.collected.value → ["Explanation of topic 0", "Explanation of topic 1", ...]
```

**Parallel each loop with `flow: tree`** — all iterations run concurrently; results are assembled in original order:
```yaml
- type: loop
  name: draft_effects
  flow: tree          # run all iterations in parallel
  collect: draft_effect
  each:
    in: prime.steps.value
    as: step
  body:
    - type: prompt
      name: draft_effect
      template: "Write a YAML effect block for: {{step}}"

# prime.draft_effects.collected.value → [block_0, block_1, ...]  (order preserved)
```

Each iteration writes into its own isolated state, merged back in index order when the loop finishes, but observers see it while it runs: every effect inside reports `on_effect_start` / `on_effect_complete` at its full path (`prime.draft_effects.iter_3.draft_effect`) from the worker thread running it, and `--live-state` shows each iteration's own steps — running or finished — before the loop completes.

**While loop example:**
```yaml
- type: loop
  name: refine
  while:
    mode: model
    template: "Does this draft need more improvement? Answer yes or no.\n\n{{prime.polish.value}}"
  max_iterations: 5
  body:
    - type: prompt
      name: polish
      template: "Improve this text:\n{{prime.draft.value}}"
```

The condition is checked between passes, once the loop has run at least
`min_iterations` passes — a pass `min_iterations` forces runs without the
condition being evaluated at all, so it costs no model call and reads no
state on that pass. Once checked, it sees the pass that just finished
under the same within-iteration names the body uses — so `{{prime.polish.value}}`
above is the latest `polish` output, not the first one. Before the first
checked pass there is nothing to see yet and the name falls through to the enclosing scope.
In `mode: cel`, the condition also sees `state.iter.index`: the index of the
*last finished* pass — `-1` on the check before the first pass, `N - 1` once
N passes have run (a pass that failed under `on_error: continue` still
counts, since the condition only knows a pass ran) — so
`state.iter.index + 1 < 3` caps a loop at 3 passes without a separate
`max_iterations`. `state.iter.count` is the same count with no `-1` offset
(`0` before the first pass, `N` once N have run); `state.iter.count < 3`
reads the same thing without the `+ 1` and is the recommended spelling for
new conditions.

#### Loop termination

Every completed named loop node writes `prime.<name>.value.termination.reason`,
one of:

| Reason | Modes | Meaning |
|---|---|---|
| `condition_false` | `while` | The condition evaluated false (after `min_iterations`) — the loop converged. |
| `collection_exhausted` | `each` | Every element was visited; nothing was cut short. |
| `max_iterations_reached` | `while`, `each` (with `each.truncate: true`) | The cap ended the loop, not the condition or the collection. `while` prints a `--verbose` warning line when this happens. An `each` loop also writes `termination.unvisited` — the count of elements it never got to. |
| `collection_unresolved` | `each` | `each.in` didn't resolve to an array (missing path, wrong type). See `meta.each_in_error`. |
| `condition_error` | `while` | The condition raised under `on_error: break`/`continue` — a broken condition can never become false, so the loop stops rather than spinning to `max_iterations`. |
| `error` | both | The loop (or a body effect under `on_error: fail`) raised, or an `each` loop's bounds check failed under `on_error: break`/`continue`. `termination.detail` and `meta.error` say why in every case. |

**`max_iterations` has no default — a loop runs until its collection or its
condition ends it.** A `while` loop with no `max_iterations` set runs until
its condition is false, however many passes that takes; set `max_iterations`
yourself if you want a floor against runaway feedback. An `each` loop with no
`max_iterations` set runs every item in its collection. When `max_iterations`
*is* set on an `each` loop, its bound is the collection: the length is known
before the first pass runs, so a collection longer than the cap is never a
runaway, it's under-provisioning. This **fails the loop at start** — before
any iteration executes — with a message naming both numbers (`collection has
144 items but max_iterations is 100`). Set `each.truncate: true` to opt into
processing just the first `max_iterations` elements; the node then records
`termination: max_iterations_reached` and `unvisited` instead of erroring.
This bounds check is gated by the loop's own `on_error` exactly like a
failed pass is: `break`/`continue` record `termination.reason: "error"` and
`meta.error` and let the run continue past the loop (0 iterations) instead
of raising; only `on_error: fail` (the default) stops the run.

#### Referencing a sibling within an iteration

A body step reading the step before it — compute → classify → score — is the
most common multi-step loop shape. Five *different* questions get five
*different* paths, and substituting one for another fails silently:

| You want | Write | Legal where |
|---|---|---|
| A step's output in the **current pass** | `{{prime.<step>.value}}` | inside the body, and inside a `while` condition |
| The **previous completed pass** | `{{prime.<loop>.prev.<step>.value}}` | inside the body only — chain flow (`each`/`while`); absent on the first pass |
| One **specific past pass** | `{{prime.<loop>.iter_<N>.<step>.value}}` | **after** the loop only |
| The **final pass** | `{{prime.<loop>.last.<step>.value}}` | **after** the loop only |
| **Every** pass's output | `{{prime.<loop>.collected.value}}` | after the loop (requires `collect`) |

```yaml
- type: loop
  name: score_items
  collect: score
  each: {in: prime.items.value, as: item}
  body:
    - type: prompt
      name: classify
      template: "Which category does this fall into? {{item}}"
    - type: prompt
      name: score            # reads classify from THIS pass
      template: "Rate this {{prime.classify.value}} item 1-10: {{item}}"
```

Rules of the form:

- **Resolution is a scope chain**: the current iteration first, then the
  enclosing scope, then root state. A name the iteration has not written falls
  through, so root inputs and effects from before the loop keep resolving.
- **Shadowing**: a body step named the same as an enclosing effect wins inside
  the body, and only inside the body. After the loop, the name means the outer
  effect again.
- **Named and unnamed loops behave identically**, in `chain` and in `tree`
  flow. (A `tree` loop parallelises whole iterations, not the steps inside one —
  body steps still run in order and still chain.) Adding or removing a loop's
  `name:` never changes which spelling resolves.
- **An `if` branch is its own link in the same scope chain.** A step inside a
  `then`/`else` branch resolves the branch's own earlier steps first, then
  falls through to whatever this rule already says for the enclosing scope —
  a loop iteration's prior steps, an outer branch's, or root state. This
  holds for a named `if` too, and for one nested inside another.
- **The bare form `{{<step>.value}}` also works** and means the same node. It is
  accepted, not preferred: a bare name can collide with a user-supplied state
  key, and `prime.`-prefixed cannot.
- **`prev` is the previous *completed* pass, body-only.** Chain flow only —
  `each` and `while` both build it, `tree` never does, since tree passes run
  in parallel and there is no previous one; referencing it in a `flow: tree`
  body is a `cof check` error. Absent on the first pass — not an empty node
  — so a template renders it empty and CEL's `has()` reads false; `.meta` is
  there the same as `.value`. A nested loop's own `prev` is independent of
  any enclosing loop's.
- **A loop without a name has no `prev`, and needs none.** Its passes write the same
  nodes, so until a step runs again, its name still means what the pass before
  left: `{{review.value}}` in the first step of a pass is the last review,
  wherever the loop stands. In the first pass there is nothing yet.
- **In a group, both spellings of the loop work in its body**: `prime.<loop>.prev`,
  and the full path `prime.<group>.<loop>.prev`, which also has the passes that
  are done. After the loop there is only the full path.
- **A container in the body** — a group, an `if` with a name, another loop — is
  part of the path as everywhere: `prime.<group>.<step>.value` for a step of this
  pass, from inside the group and after it.
- **`{{prime.<loop>.<step>.value}}` does not resolve, by design**, in the loop or
  after it. `prime.<loop>`
  is the loop's own node — it holds `iter_<N>`, `last`, `collected` and `meta`,
  never body step names. `cof validate` warns on it, and on the equivalent
  `{{> <loop>.<step>}}` partial reference, which reads through the exact same
  state and fails the exact same silent way.
- **`iter_<N>` inside the body is a trap.** `N` is a constant, so it does not
  render empty — it renders *pass N's* output during every pass, which is
  plausible-looking stale data. `cof validate` warns on this too, and on the
  equivalent `{{> <loop>.iter_<N>}}`.
- **`last` is post-loop only, like `iter_<N>`.** It is written when the loop
  completes, so inside the body (or the `while` condition) it resolves to the
  previous pass at best — write `{{prime.<step>.value}}` for the current pass.
  `cof validate` warns on in-body use, and on the equivalent `{{> <loop>.last}}`.
- In CEL the same forms apply with the `state.` prefix and no braces:
  `state.prime.<step>.value`.
- **A loop's `each.as` binding and its iteration index are also legal
  `state.<name>` reads in CEL, but only inside that loop's own body** — see
  [CEL Expressions](#cel-expressions).

#### Bare sibling references everywhere, not just inside a loop/`if`

The bare form above (`{{<step>.value}}` for `{{prime.<step>.value}}`) works
the same way in *every* container, not only inside a loop body or an `if`
branch: at the document root, inside a `dynamic` (`chain` or `tree`), inside
a `use` effect's own child document, in a `finally:` block, and inside a
decomposition or reflector plan's own generated effects. "The
container's own effects" includes an unnamed (transparent) `if`'s own
branches and an unnamed loop's own body, at any depth through further
unnamed nesting — they write their own effects straight into the enclosing
container's namespace, having none of their own, so a bare reference to one
of them resolves from anywhere in that namespace, not only from inside the
`if`/loop itself.

A bare head naming an effect of the nearest enclosing container resolves
exactly as the dotted form at that point would — live, after `resume:
restart`, with saved or resumed state, and inside a `flow: tree` branch's
own snapshot. A nested container (any `dynamic` but the document's own
root, a `use`/decomposition child's own root) resolves through
its own self-alias — its declared name, always a live top-level context key
while it renders its own children's templates — rather than a dotted path
computed from its place in the chain, which would not be live while a loop
body, an `if` branch or a tree branch is running it; the document's own
root and a `use`/decomposition child's own root resolve through
`prime` the same way, since that is their own self-alias too.

This is the same lookup consulted only once Mustache's own scope chain has
missed on every other name: a loop binding, `iter`, `input`, `prime`,
`runtime`, an ancestor dynamic's own self-alias, and every other existing
context key always win first — the fallback above (the container's own
effects, then each enclosing container's, nearest first) is tried only
after all of those miss, and a loop body's/`if` branch's own sibling still
shadows an outer name exactly as above. Inside a Mustache section, the
section's own items are checked first; only a name the items lack falls
back to an outer effect's name. As with the loop-body form, the bare
spelling is accepted, not preferred, for the same reason: it can collide
with a user-supplied state key, and `prime.`-prefixed cannot.

A bare reference whose head matches a declared `interface.inputs` name is
not an error when an effect in scope also has that name — the effect wins,
the same nearest-wins rule above, and the declared input is unreachable
bare at all from there (write `{{input.<name>}}`). It is a hard error from
`cof check` only when no effect in scope shares the name.

---

### `reflector`

A planning-time effect. Instead of executing a fixed set of effects, the reflector asks a model for a plan, checks it, and executes it. It can run multiple planning cycles (`max_iterations`). Used for adaptive, open-ended tasks where the number of steps is not known ahead of time.

The built-in prime constrains the plan's step descriptions and every generated effect's `template` to ASD-STE100 Simplified Technical English — short, imperative, unambiguous sentences — so generated steps read consistently for the small models and humans that consume them next. A custom `prime_template` opts out of this constraint; it is the author's choice to keep it or not.

**State output paths:** `prime.<name>.generated.iter_<cycle>.<effect>.value` for what an effect of a plan left, `prime.<name>.inner.<plan_from_step>.value` for the last plan as the model wrote it, and `prime.<name>.meta.iterations` for one record per cycle (`done`, `stop`, `parsed`, `plan_text`, `error`, and `repairs` if a plan was [refused](#refused-plans)). `prime.<name>.value` is `true` when planning finished, and `false` when a cycle failed, which fails the reflector and with it the run: it has no `on_error` of its own.

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"reflector"` | yes | — | |
| `name` | string | yes | — | Name pattern |
| `effects` | array | yes | — | Inner effects template used as the base dynamic per planning cycle |
| `flow` | string | no | `chain` | Flow for inner dynamic |
| `plan_from_step` | string | no | `propose_steps` | Inner effect whose output drives the plan |
| `max_iterations` | integer | no | `1` | Maximum planning cycles |
| `generated_key` | string | no | `generated` | State key for generated effects |
| `stop_on_done` | boolean | no | `true` | Stop when plan signals completion |
| `max_effects` | integer | no | `8` | Max top-level effects per planning cycle. Enforced: a generated plan over the cap is an invalid plan (same path as a plan that fails to parse), with an error naming the count and the cap. Never truncated. |
| `max_steps` | integer | no | `8` | Alias for `max_effects` |
| `max_repairs` | integer | no | `3` | How often the planner is asked again when its plan is [refused](#refused-plans), 0 to 10, for each planning cycle. `0`: a refused plan fails the reflector at once |
| `prime_template` | string | no | built-in | Custom prime template for planning, rendered with Mustache (see below). The built-in prime enforces ASD-STE100 Simplified Technical English on generated plan text; supplying your own opts out |
| `allow_tools` | array of string | no | `[]` | Literal list of tool provider names the generated plan may use beyond what this document already uses itself, statically. A reflector's plan is always generated, so it is checked against a tool-provider allowance: the providers this document already uses (`type: tool` effects anywhere in it, including a literal `use: inline:` child's own text) plus this list. Must be a literal list of plain strings naming known providers — a Mustache template, a `{from: ...}` reference, or an unknown name is a `cof check` error. `sql` is every kind of database; without it, the plan may use the kinds that this document uses. See [Generated documents and tools](#generated-documents-and-tools). |
| `label` | string | no | — | Mustache template rendered when this reflector starts, against the run's own state — see [Labelling an effect](#labelling-an-effect) |

**Example:**
```yaml
- type: yield
  name: goal          # the planner reads its goal from prime.goal.value
  template: "{{input.user_goal}}"

- type: reflector
  name: research
  max_iterations: 3
  effects:
    - type: prompt
      name: propose_steps
      template: "Write the plan now."
```

**The plan** is a YAML document with a `done` flag and a list of `effects`; code
fences around it are tolerated. An empty `effects` list ends the reflector. So does
`done: true`, without running the effects beside it, unless `stop_on_done: false`.

**What the planner sees.** The built-in planning text with the goal in it (below),
and the template of the planning prompt, which renders against the reflector's own
node and not against the run's root: `{{input.x}}` and `{{prime.x.value}}` are
empty there, and `{{generated.iter_0.<effect>.value}}` is what an earlier cycle's
effect left. The planning text itself is not rendered a second time: a `{{...}}` in
the goal, or one that a `prime_template` writes between other delimiters
(`{{=<% %>=}}{{prime.<name>.value}}<%={{ }}=%>`), reaches the planner as it is.

**What the plan sees.** It runs as a child document with its own state, so it
reads neither the parent's `input` nor its `prime`. A Mustache tag in it is filled
in at one of two times, as in an [`inline:` child](#the-tags-of-an-inline-child):
one that names a step of the plan when its own step runs, with what that step
wrote, and any other one before the plan starts, from the reflector's surroundings.
`{from: <path>}` and CEL expressions are resolved while the plan runs, and read
only the plan.

**A plan is checked before it runs.** One that isn't a valid orchestration, that
names a tool there isn't (`prime.look: Unknown plugin: 'grepp'. Supported plugins:
...`), or that has a `use` of a document that can't be found (`ref:`, `path:` or
`orchestration:`), is refused before any of its steps runs. The document is
looked up where the step itself would look, wherever in the plan the `use` is,
also in an `inline:` child or a branch that wouldn't be taken. Nothing is
downloaded for it: a library source that was never fetched is named with the
`cof library refresh` command it needs. Two kinds of `use` are left to the run:
one whose name still has a Mustache tag in it, and one whose failure an
`on_error` absorbs, its own (`skip` or `continue`) or that of a `dynamic` or
`loop` around it. So a plan can't write a document in one step and use it by its
path in a later one, unless that `use` has such an `on_error`.

<a id="refused-plans"></a>
**A refused plan is written again.** Refused is a plan of which no step has run: it
can't be read as YAML, breaks a rule of the language, has more steps than
`max_effects`, uses a tool or a document that doesn't exist, or a tool that it
[isn't allowed](#generated-documents-and-tools). The prompt that wrote it
(`plan_from_step`) is then asked again, up to `max_repairs` times: with everything that
it was asked at first, the refused plan, and the reasons. The question has the first
20,000 characters of the plan and at most 20 reasons. The other steps beside the prompt
don't run again. The new plan is checked in the same way.

- If the last one is refused, too, the reflector fails: `4 plans were refused. The last
  one: ...` With `max_repairs: 0`, or if nobody can be asked again, the error is the
  reason alone.
- The refused plans are in `meta.iterations[].repairs`, the oldest first, each with its
  `plan_text` and `error`. The other fields of the record are those of the last plan.
- A plan of which a step ran, and failed, isn't refused. It fails the reflector.
- Repairs aren't cycles: each cycle of `max_iterations` has `max_repairs` of its own. The
  prompt's own `retries`, and what it does about an answer that doesn't fit its `schema`,
  belong to one question, and each repair has them, too.
- Each question is a call of the model. It counts towards the totals of the run and
  towards its [limits](#limits-for-a-whole-run), and a limit that is reached ends the run between two
  repairs, too. The events have a `start` and an `end` of the planning step for each.
  With `--verbose`, `cof` prints a line for each refused plan, with the reasons.
- Only a `prompt` is asked again. If the plan comes from another kind of step, such as a
  `tool` (the `agent` tool, too) or a group, a refused plan fails the reflector at once.
  A `prompt` in an `if` or a `loop` without a name counts as one from a group.

A reflector is the effect most worth switching off for a single run: a profile
with `effects.research.enabled: false` turns agentic planning off while leaving the
rest of the orchestration intact — see [Disabling Effects](#disabling-effects).

**`prime_template` renders with Mustache** — the same rule as any other prompt
template (no HTML escaping) — and sees exactly three variables, read from the
run's root state, not from the reflector's own node:

- `{{goal}}` — the value of a top-level effect named `goal` (commonly a
  `prompt`), i.e. `prime.goal.value` at the run root. Empty when the
  orchestration has no such effect, or it hasn't produced a value yet.
- `{{context}}` — a concise, redacted summary of `runtime.effective_settings`:
  the run's `model`, `adapter`, and enabled `plugins`, as JSON. It is passed
  through the same redaction `runtime.effective_settings` itself gets before
  being embedded in state, and capped at 2000 characters, so it stays a
  planning hint rather than a full settings dump and never carries a secret.
  Empty when `runtime.effective_settings` hasn't been recorded yet.
- `{{max_effects}}` — this effect's own `max_effects`/`max_steps` value.

All three are best-effort: a reflector nested under a loop, dynamic, or
conditional still reads the run's true root, not its immediate container —
including a reflector that is a branch of a `flow: tree` dynamic or a
parallel loop, where the branch's own state is otherwise isolated from the
rest of the run.

A malformed Mustache template, or one that still writes a `str.format`-style
single-brace placeholder (`{goal}`, `{context}`, or `{max_effects}`, not part
of a `{{...}}` tag), is a `cof check`/`cof run` error naming the fix.

**A `prime_template` nested inside a `use: inline:` child, or inside another
reflector's own generated plan, needs its `{{goal}}`/`{{context}}`/
`{{max_effects}}` tags protected from the *enclosing* document's own render.**
A `use: inline:` child's whole text is itself a Mustache template, rendered
against the parent's context before it is ever parsed as YAML; a reflector's
generated plan renders every string leaf the same way. Only tags that name a step
of the child [wait](#the-tags-of-an-inline-child), so `{{goal}}` does if the child
has a step of that name, and the other two never do. Either render reaches
a nested `prime_template` string before the nested reflector itself ever gets
to render it, so a literal `{{goal}}` written there is consumed by the outer
render instead — against the outer context, where `goal` is usually empty —
and never reaches the nested reflector's own render at all. Protect it with a
Mustache set-delimiter tag, so the outer render leaves it as literal text:

```yaml
prime_template: "Plan it. Goal: {{=<% %>=}}{{goal}}<%={{ }}=%>"
```

The nested reflector's own render still sees `{{goal}}` and fills it in
normally — only the *outer* render treats it as plain text. The same applies
to `{{context}}`/`{{max_effects}}`, and to a plain hand-written child loaded
by `path:` or `ref:` instead: its content is never rendered by the parent at
all, so this does not apply there.

---

### `timeout_ms` from state

A `prompt` or `tool` effect's `timeout_ms` is an integer literal, or a reference to a value in state that is read when the effect is dispatched:

```yaml
- type: tool
  name: session
  provider: agent
  timeout_ms: {from: prime.spec.value.timeout_ms, default: 3600000}
  params_json: "{{{prime.spec.value.agent}}}"
```

| Key | Type | Required | Constraints |
|-----|------|----------|-------------|
| `from` | string | yes | A state path, rooted like every other [`{from:}`](#params-by-reference): `input.`, `prime.`, `runtime.`, or an enclosing loop's binding (`each.as`, `iter`). `cof check` rejects any other root |
| `default` | integer | no | A positive integer, used when the path is missing (or `null`) |

- **When.** Resolved for each attempt, at the moment that attempt is dispatched, from current state, so a retry reads whatever the state holds by then. In a loop body it sees the iteration's bindings; in a `use` child it sees the child's own `input.*`. `use` has no `timeout_ms` of its own: a child's `prompt` and `tool` effects read theirs from the child's inputs, e.g. `timeout_ms: {from: input.budget_ms}`.
- **What it must be.** A positive integer. A string (even `"5000"`), a float, a boolean, `0`, a negative number, an array or an object fails the effect, with an error that names the path: `Tool effect 'session': timeout_ms '{from: prime.spec.value.timeout_ms}' resolved to '90'; expected a positive integer.` A resolution failure is not retried: it fails the effect under its `on_error`, like a template that does not render.
- **Missing.** A path that is missing or holds `null` takes `default`. Without a `default` it fails the effect: `timeout_ms '{from: <path>}' did not resolve to a value and has no default.`
- **Everything else is as for a literal.** The resolved value is rounded up to whole seconds, a prompt's is capped by the adapter that attempt dispatches to, and `retries` and `on_error` apply as usual. A dry run (`--dry-run`) dispatches nothing and resolves nothing.

### `tool`

Executes a non-LLM side-effect via a named plugin. The plugin runs synchronously and writes its result to state. Tool effects do not require an `adapter` or `model` at the orchestration level — those fields only need to be set if the orchestration also contains `prompt` effects.

**State output path:** `prime.<name>.value`

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"tool"` | yes | — | |
| `name` | string | yes | — | Pattern `^[A-Za-z_][A-Za-z0-9_]*$`; `iter_<N>` reserved; `value`/`meta`/`input`/`prime`/`runtime` reserved |
| `provider` | string | yes | — | Plugin name, such as `shell`, `http`, `fs` or `ffmpeg`. An unknown one is an error that lists them all |
| `prompt` | string | no | — | Primary input text. Mustache-rendered. For comfyui: the image generation prompt |
| `model` | string | no | — | Model/checkpoint name. For comfyui: checkpoint filename |
| `params` | object | no | `{}` | What the tool takes: [Tools and their parameters](tools.md) has every tool's, and `cof info tool:<name>` prints one of them. All string values support Mustache rendering. A leaf anywhere in `params` (any depth, in objects and lists), `{from: <path>}`, passes the value at that path unchanged instead of rendering it (see [Params by reference](#params-by-reference)). Takes precedence over top-level `prompt`/`model`. What is wrong with them is said [before the run](#tool-params-checked). Quote every `args` entry: an unquoted `0x1`, `off` or `-0` reaches the tool as `1`, `False`, `0` (`cof check` warns) |
| `params_json` | string | no | — | A Mustache template rendered to text and parsed as JSON, producing a real array/object instead of a Mustache-rendered string. Deep-merged over `params` (wins on overlapping keys). See [`params_json`](#params_json) below |
| `timeout_ms` | integer or `{from, default}` | no | — | Per-effect timeout in milliseconds. Or read it from state, `{from: <path>, default: <int>}`: see [`timeout_ms` from state](#timeout_ms-from-state) |
| `retries` | object | no | — | `{max_attempts, backoff_ms}` — `backoff_ms: 0` means no wait between attempts; a missing `backoff_ms` is the default of 1000 ms. See [Retries](#tool-retries) below |
| `expect` | string or object | no | — | Output check, run after a successful attempt; a failed check is retried under `retries` like any other failure (`backoff_ms: 0` means no wait between attempts; a missing `backoff_ms` is the default of 1000 ms) — see [`expect`](#tool-expect) below |
| `on_error` | string | no | `fail` | `fail`, `skip`, `continue` |
| `description` | string | no | — | |
| `label` | string | no | — | Mustache template rendered when this tool starts, against the same context `params`/`params_json` render against — see [Labelling an effect](#labelling-an-effect) |
| `group` | string | no | — | Joins a named concurrency-group slot (`runtime.concurrency_groups.<name>`) — see [Concurrency Limits](#concurrency-limits). Must name a group `runtime.concurrency_groups` defines; `cof check` rejects an unknown one |

<a id="tool-params-checked"></a>
#### Checked before the run

Circuitry knows what each of its tools takes ([Tools and their parameters](tools.md)), and compares every `tool` step with it before anything runs:

```yaml
effects:
  - type: tool
    name: page
    provider: notion
    params: {mode: create_page, parent_id: "{{input.database}}", title: Report}
  - type: tool
    name: text
    provider: fs
    params: {mode: open, path: notes.txt}
```

```
Invalid
 - effects[0]: the tool 'notion' needs 'properties', a mapping, in mode 'create_page'.
 - effects[1]: 'mode' of the tool 'fs' can't be 'open'. It can be 'read', 'write', 'append', 'list', 'stat', 'exists' or 'delete'.
Warning: effects[0]: the tool 'notion' has no parameter 'title': it is ignored. In mode 'create_page' it takes 'mode', 'parent_id', 'data_source_id' and 'properties'.
```

| In `params` there is | |
|---|---|
| a parameter that the tool doesn't have | a warning, with "did you mean" for a slip. **In a later release it will be an error.** It is one now if the tool needs the parameter that was meant |
| no parameter that the tool needs, in the `mode` that the step chooses | an error |
| a `mode`, or another value that isn't one of those possible | an error if the tool refuses it, else a warning |
| a value of the wrong kind, such as a list for a text | an error if the tool refuses it, a warning if it leaves it out, and nothing if it can read it (`"5"` for a number) |
| a parameter that this `mode` doesn't use, or that only counts together with another one | a warning; an error if the tool refuses it |
| two parameters that exclude each other | an error if the tool refuses them, else a warning for the one that doesn't count |

- **An error stops the run before its first step.** `cof check`, `validate_yaml` and the check of a plan that a model makes during a run have the same errors and warnings. So has a document that a `use` step runs: it is refused before its own first step.
- **A run says it, too, when the tool has no such parameter**: once and before its first step, on stderr and among the `warnings` of its result. That goes for the documents that it uses as well, each with its path, except for one that only a template names. The other warnings are said by `cof check` alone.
- **Where the run can go on without the step** (its `on_error`, or that of a group around it, lets it), an error is a warning instead.
- **Nothing is said before the run about what is filled in when the step runs**, a template, `{from: ...}` or `{secret: ...}`, nor about what depends on it: with `mode: "{{input.mode}}"` a missing parameter isn't reported.
- **A value of the wrong kind that is filled in fails the step** before the tool begins, where the tool would do something else with it than you meant: a list for the `stdin` or the `cwd` of a program, a text for the `header` of `csv`. It fails under its `on_error` but without `retries`, because it would be the same again.
- **Nothing is said about a value that is empty, `false` or 0** where the parameter wants something else. Many tools take that as if the parameter weren't there (`thinking: ""` of `agent`, for any `engine`); one that refuses it says so when the step runs. For a text with which the tool would do something else, such as `stdin` and `cwd` of a program, `body` of `http` or `subject` of an email, only an empty text counts as nothing: an empty list or mapping, `false` and 0 are treated like any other list, mapping, true or false, or number.
- **[`params_json`](#params_json) is checked when the step runs**, just before the tool is called, together with `params`. An error fails the step, under its `on_error` but without `retries`, because it would be the same again. A warning is in the step's `meta.warnings`.
- **`ask`, `cel` and a few others** check some of their parameters themselves, and say it in their own words.
- **A tool of an extension** isn't checked: Circuitry doesn't know what it takes.

#### Params by reference

A string `params` value is Mustache-rendered, so it always reaches the plugin as
text (unless `params_json` builds it from JSON, see below). To pass a value
as it is — an array, an object, a number, a boolean — anywhere inside
`params` (any depth, in objects and lists), write `{from: <path>}`:

```yaml
- type: tool
  name: get_equity_quotes
  provider: mcp
  params:
    server: robinhood
    tool: get_equity_quotes
    arguments:
      symbols: {from: prime.symbol_list.value}      # a native array, not a string
```

This resolves exactly like a `use` effect's by-reference `inputs` (see
[Inputs by reference](#inputs-by-reference)): the same scope — state
namespaces and the bindings of an enclosing loop (`each.as`, `iter`,
`prime.<loop>.prev`) — and the same compile-time rooting check at `cof check`
time.

- A path that doesn't resolve is an error naming the param's own path
  (`Tool effect '<name>' param '<path>': '{from: ...}' did not resolve to a
  value.`), unless the leaf also carries `default:` — then that value is used
  instead:
  ```yaml
  params:
    symbols: {from: prime.symbol_list.value, default: []}
  ```
  A path that resolves to an explicit `null` counts as unresolved too — there
  is no way to tell "missing" from "stored null" — so it also raises (or
  falls back to `default:`), unlike a `use` effect's input reference, which
  passes `null` through as the value.
- `as: json` hands the value over as compact JSON text instead (keys in their
  stored order, non-ASCII text kept as is) — for a param that must be a
  string, such as a CLI argument in `shell`'s `args`. It works at every place
  `{from:}` does, list items included, and `default:` is applied before the
  value is serialized:
  ```yaml
  params:
    command: mytool
    args: [record, --meta, {from: prime.session.meta, as: json, default: {}}]
  ```
  The last `args` entry is then the text `{"k":1}`, or `{}` when
  `prime.session.meta` didn't resolve. A value JSON can't carry (`NaN`,
  bytes, ...) fails the effect with `Tool effect '<name>' param '<path>':
  '{from: ..., as: json}' did not serialize to JSON: ...`. `json` is the only
  `as` value: `cof check` rejects any other. A bare `as: null` is the same as
  omitting `as` entirely — the leaf still passes the value by reference, typed.
- Only a mapping with the key `from` (optionally plus `default` and `as`) is a
  reference. Any other mapping — including one with other keys mixed in — is
  passed through literally, same as today. To pass a *literal* one-key
  `{from: ...}` object to a plugin, use `params_json` instead. A
  `{secret: <name>}` reference follows the same rule (see
  [Secrets](#secrets-in-http-headers-and-a-subprocess-tools-env)).
- A security-sensitive param a plugin treats as its own allowlist (today:
  the `shell` plugin's `allowed_commands`) must stay a literal list of
  strings written in the document: `{from: ...}` there — as the whole value
  or as a list item — is rejected at `cof check` time and again at run time,
  the same as a templated string entry, so neither runtime state nor
  `params_json` can widen what a document is allowed to run.

**`on_error` and preflight — optional tools:** `cof check`/`cof run` check every tool that a document uses before anything runs, and one that isn't ready (`ffmpeg` not on `PATH`, a key that isn't set) stops the run. It is a warning instead (`tool 'gh' unavailable; effects ['related'] will fail and the run goes on`) when the run can do without it: when each step that needs the tool has `on_error: skip` or `continue`, or a group around the step does — a `dynamic` with `on_error: skip` or `continue`, or a `loop` with `break` or `continue`. The run then begins, and each such step fails when it is reached, with the tool's own error in its `meta.error`. An `if`'s own `on_error` is about its condition, not about the steps in its branches; it counts for a `mode: decision` condition, which needs the `systemone` tool. One step that needs the tool and may not fail makes it required again, and the error names that step. A tool that doesn't exist or whose settings are wrong always stops the run. Unlike a tool, an adapter is optional only by the `on_error` of the `prompt` itself (above).

<a id="tool-retries"></a>
**Retries.** `retries: {max_attempts, backoff_ms}` — same two fields, same default (unset: one attempt, no retry) and the same exponential-backoff-with-jitter curve (capped at 60s) a prompt's `retries` uses: `backoff_ms: 0` means no wait between attempts, and a missing `backoff_ms` is the default of 1000 ms. What counts as worth retrying differs by provider family: an **HTTP-family** tool (`http`, `web_fetch`, `webhook`, `linear`, `systemone`) classifies its failure by status the way an adapter dispatch does — 429, 408 and 5xx retry; any other 4xx (400, 401, 404, 422, ...) does not, so a request that can never succeed doesn't spend the rest of the budget trying. A `Retry-After` response header, when the plugin can read one, overrides the computed wait the same way a prompt's does — parsed per RFC 9110 §10.2.3 on both engines (see `retries` above). Every other (**process**) tool — `shell`, `ffmpeg`, `comfyui`, and the rest — retries on any failure: there is no status to classify, and a process failing once (a transient GPU-watchdog kill, a flaky read) is exactly the case this exists for. `meta.created_at` is the start of the first attempt, not reset on a retry, so a duration computed from it includes every attempt's backoff — the same rule a prompt's and a `use` effect's `retries` use. `meta.retries_used` records how many it took, set on both a successful and a failed outcome alike; it's absent, not `0`, when the first attempt is also the last — again the same as a prompt's and a `use` effect's. When more than one attempt ran, `meta.attempts` keeps every one; see [Every attempt](#every-attempt-metaattempts).

<a id="tool-expect"></a>
**`expect`.** An output check run once an attempt otherwise succeeds. Either a CEL expression — a bare string is shorthand for `{mode: cel, expr: <string>}` — evaluated over this effect's own `value` and `meta` (bound directly, not under `state.`) plus `state` (bound the usual way), e.g. `expect: "has(value.prompt_id)"`; or `{mode: model, template: ...}`, which asks yes/no the same way a model-mode `if` does, on the run's own adapter/model, and records its tokens. A false or unreadable expectation fails the attempt with `expect failed: <expr or template summary>`, after which `retries` and `on_error` apply exactly like any other failure — an expect failure is always worth retrying, since (unlike an HTTP status) it carries no classification of its own. The outcome lands at `meta.expect` (`{mode, result, expr|template, error?, tokens_sent?, tokens_received?, tokens_cached_in?, tokens_cache_write?, cost_usd?}`, the last three present only when the reply carried them).

**Timeout:** `timeout_ms` on the effect wins, rounded up to the next whole second — a sub-second budget (e.g. `250`) never floors to a 0-second timeout, which some plugins would treat as "fail instantly" and others (curl-based ones) as "no limit at all". Unset, the tool's own default comes from `runtime.tools.timeout_seconds` in config (300s if that's unset too) — independent of `runtime.adapters.<name>.timeout_seconds`, the LLM adapter's socket timeout; a tool-only run, or one on the no-op adapter, still gets a real budget. See [Timeouts](./guidebook/11-configuration.md#more-time).

Not every plugin can actually be bounded by it:

| How a plugin honors it | Plugins |
|---|---|
| Subprocess timeout (`subprocess.run(timeout=...)` or curl `--max-time`) | Every binary-wrapping plugin: `ffmpeg`, `shell`, `git`, `gh`, `ripgrep`, `sed`, `awk`, `pandoc`, `imagemagick`, `exiftool`, `gpg`, `docker`, `kubectl`, and the rest of that family. `comfyui` and `web_search`/`weather` apply it to their own curl calls |
| Own network call | `web_fetch` (its own `params.timeout_ms`, when set, shortens it for that call — never extends past the effect's budget), `rss`, `wikipedia` (retries disabled so it can't multiply the budget), `whois`, `http`, `slack`, `notion`, `jira`, `github`, `gdrive`, `gcalendar`, `s3`, `linear`, `systemone`, `email_smtp`, `webhook`, `dns`, `mcp_client`, `playwright`, `screenshot`, `discord` (via a background thread with a deadline, since discord.py's webhook send has no timeout parameter of its own). These apply the timeout per socket operation (connect, each read, etc.), not to the whole call. |
| Sandboxed child process, killed on overrun | `python_eval` |
| Process-group timeout: the whole group is killed on overrun, the CLI and everything it started | `agent` (one budget for the whole session, its repair turn included) |
| Ignored — pure in-memory, nothing to bound | `cel`, `json`, `xml`, `csv`, `regex`, `hash`, `hex`, `uuid`, `base64`, `gzip`, `zip`, `tar`, `fs`, `env_vars`, `validate_yaml`, `html_extract`, `pdf_extract`, `math`, `clock`, `system_info`, `process_list` |
| Ignored — has its own, separate bound instead | `service` (its readiness wait, `params.ready_timeout_ms`, default 60s, is capped by the effect's budget; the process it starts is not bounded by it — it is meant to outlive the call), `port_check` (`params.timeout_ms`, socket-level, default 2s), `surrealdb` (the SDK's own socket timeout), `embed`/`rerank`/`vector_search` (local inference; the first call per model can also trigger an unbounded download) |

<a id="tool-output-limit"></a>
**Output limit:** one step brings back at most 10 MB (a MB is 1,048,576 bytes), so that a search over the wrong folder can't fill the memory, the state and the next prompt. `max_output_mb` changes it: a number over 0, a fraction too. There is no "unlimited"; a large number does it. The first of these that is set counts:

1. `params.max_output_mb` on the step,
2. `runtime.plugins.<tool>.max_output_mb` in config,
3. `runtime.plugins.max_output_mb` in config, for every tool.

```yaml
- type: tool
  name: log
  provider: git
  params:
    args: [log, --patch]
    max_output_mb: 50
```

Over the limit the step fails at once, and isn't tried again, whatever `retries` says: it would be the same. `value` is `null`, `on_error` applies, and `meta.error` names the limit and the setting that raises it. Up to the limit, nothing changes.

| What is counted | Where |
|---|---|
| Each of the two streams of a program, `stdout` and `stderr`, while it prints. Over the limit the program is stopped with everything it started, as on a timeout, also under `allow_nonzero`. `meta.stdout` and `meta.stderr` have what it had printed, and the one that went over ends with `[cut here: more than 10 MB came]`; `meta.exit_code` is `null` | Every tool that runs a program: `shell`, `git`, `gh`, `ripgrep`, `pytest`, `ffmpeg`, `docker`, `gpg`, `diff_patch`, `pdf_render` and the rest of that family |
| The body of an answer, an error's too, as it is once unpacked. One whose `Content-Length` is over the limit is refused before it is read | `http`, `web_fetch`, `webhook`, `linear`, `rss`, `web_search`, `weather`, `comfyui` (an image only with `image_output: base64`), `s3` `mode: get` without `path`. `http` never asks for a packed body and doesn't unpack one, so it counts such a body as it came |
| A file that becomes the value, or a text that a library read | `fs` `mode: read`, `csv` with `from_path`, `gzip` unpacking a value, `pdf_extract` `mode: text`, `wikipedia` `summary` and `text`, `playwright` `text` and `html`, the text of an `mcp` result |
| The rows that come back, as JSON text, those of all statements of a `transaction` together. Over the limit nothing of the transaction counts, so a write whose `RETURNING` gives too much is taken back. `mode: execute` brings no rows back, so nothing is counted there | `sql` |

What goes to a file isn't counted: `http` with `save_to` has its own `max_bytes`. The `agent` tool, `surrealdb`, `postgres` (the old name of `sql`) and the other tools that aren't in the table have no such limit yet, and `systemone` refuses an answer of more than 32 MB by itself.

A document that isn't trusted (a library entry, a generated plan) may lower the limit for its own steps. It can't raise it over what the config says, or over 10 MB when the config says nothing: a larger number counts as that.

**Capability consent (#275):** a document that did not come from the user's
own disk — a `cof run-library`/`run_shared_orchestration` asset, a remote
(refreshable, e.g. `github`) library source run by bare name or by the raw,
resolved path of that source's own cache directory (#337), or any
`use: ref:` child, reached from *any* document, trusted or not (and an
`orchestration:` one that the library resolves, which is the same thing under
the field's older name) — is gated on an explicit yes before it may `shell`,
`python_eval`, `fs-write` (write or delete a local path), `fs-read` (read
one), reach the `network`, or read the process's environment variables
(`env`), or `ask` you a question, the first time. A path-run document (`cof run ./my.yml`) is never
asked about its own effects (see [Host settings versus orchestration documents](./threat-model.md#6-host-settings-versus-orchestration-documents)
for the parallel rule on host settings), only about what it uses from a
library: a `use: ref:` child, or a file inside a refreshable source's cache
directory, which is fetched content regardless of what string names it, a
`use: path:` or the command line. The gate is the same on every surface — CLI, TUI, SDK, MCP, REST (#334) — see
[Threat Model §9](./threat-model.md#9-capability-consent-for-a-document-that-is-not-the-users-own) for how each one reaches it and for the full gate, and
[Trust](./guidebook/12-trust.md#when-you-are-asked) for what you see on the command line. A
`cof run-library` run replayed via `cof run --last` or the TUI Runs view
carries the same classification into the replay (#337). Each provider's capability tag
(`circuitry.plugins.capabilities.PLUGIN_CAPABILITIES`):

| Capability | Providers |
|---|---|
| `shell` | `shell`, `agent`, `docker`, `kubectl`, `gh`, `git`, `yt_dlp`, `ripgrep`, `pytest`, `awk`, `sed`, `pandoc`, `mediainfo`, `imagemagick`, `exiftool`, `7z`, `ping`, `traceroute`, `linter`, `ocr`, `gpg`, `diff_patch`, `pdf_render`, `ffmpeg`, `service` |
| `python_eval` | `python_eval`; `vector_search`, whose store can hold Python that chromadb runs as it opens it; `embed` and `rerank` with a model from a local folder, which can bring Python along |
| `fs-write` | `agent`, `fs`, `tar`, `zip`, `gzip`, `vector_search`, `gdrive`, `screenshot`; `sql` with `kind: duckdb`, and with `kind: sqlite` unless it is `read_only` |
| `fs-read` | `pdf_extract`; `sql` with `kind: sqlite` or `kind: duckdb`; `csv`, `xml`, `html_extract` and `hash` with `from_path`; `s3` when it uploads a `path`; `comfyui` with a `reference_image`; `playwright` and `screenshot` on a `file://` page, and `rss` on anything but a web address |
| `network` | `agent`, `comfyui`, `http`, `email_smtp`, `port_check`, `dns`, `whois`, `rss`, `wikipedia`, `webhook`, `web_fetch`, `web_search`, `weather`, `s3`, `surrealdb`, `sql` with any kind but `sqlite`, `postgres`, `systemone`, `mcp`, `linear`, `slack`, `discord`, `github`, `jira`, `notion`, `gcalendar`, `gdrive`, `playwright`, `screenshot`, `docker`, `kubectl`, `gh`, `git`, `yt_dlp`, `ping`, `traceroute`, `service`, `embed`, `rerank`, `vector_search` |
| `env` | `env_vars`; a model that is a server's address (below) |
| `ask` | `ask` |

**What the yes covers.** The document and all that it uses, as it was: its
prompt files, the files it names by `use: path:`, the library entries it names,
what those use in turn, and the profiles in its `profiles` folder.
`cof trust <document>` lists them. When any of it changes, or a name in it leads
somewhere else, the document asks again. (Entries that ship with Circuitry
don't count, and are free to use.)

What couldn't be seen beforehand, because only a template names it, or what
changed during the run, doesn't run in a document that was approved for
something: its text could tell an approved step what to do. To allow it for one
run, give that run everything the document may do with `--allow-capabilities`.
(`cof run`, `cof run-library`, electricity and the SDK have that option. Over MCP
or REST, and in the TUI, such a document can't do it.)

A yes is for that one document. A library document can't use what you approved
for another one, and in a document of your own, each library document that it
uses asks for itself.

**What counts.** A tool's `params` are judged as written: a `from_path` that is a template, and
any `params_json` beside one of these tools, counts as reading a file.
`shell`, `python_eval` and `fs-write` can read files too, so a tool with one
of those doesn't ask for `fs-read` as well.

Some things need consent that are no tool effect:

- **A prompt's image `assets`** are read, or fetched by whoever runs the
  model. A `ref` with a URL needs `network`, since that URL can carry anything
  the document knows, a local path needs `fs-read`, and a `ref` that starts
  with a template needs both.
- **A prompt's `params`** go to the model's provider as they are. The ones
  that say how to answer (`temperature`, `stop`, `reasoning_effort`,
  `response_format` and the like) need nothing. Any other key (`messages`,
  `tools`, `mcp_servers`, ...) needs `network`, and so does an address inside
  any of them: they can have the provider open it.
- **A `model:` that is a server's address** (litellm takes
  `oobabooga/https://…`) needs `network` and `env`: that server is sent the
  prompt, and your API key for the service too by some versions of litellm.
- **A `use: path:` to a file outside the folder the document came in**, or back
  into it through another folder or a link outside, needs `fs-read`. So does one to a file that isn't
  there, as the run looks for it where you are, too. That folder is the tree a remote source fetched, or a
  `cof run-library` asset's own directory. An entry of a `folder` source is on
  your disk already: it may name any file in that source's folder, or in the
  project around it. A file of the document's own, beside it or else from the
  folder you run it from, is taken before any of yours. A library entry that is
  a link to a file in none of your libraries is such a file, too, wherever the link
  leads: it needs `fs-read`, and without that it isn't there. So is a library's
  `manifest.json` that is such a link: a `ref:` that is looked for in that library
  needs `fs-read` then. The older `orchestration:` with a plain name
  (`summary`, not `summary.yml` or `../summary`) never leads to a file of yours in such a
  document, only to one of its own or to a library entry.
- **What steps written at run time may use**, the `allow_tools` of a
  `reflector` or a `use: inline:`, is asked about up front with the rest.

All of this is checked again when a tool, a prompt, an image or a child is
about to run, with the values it runs with. What turns out to need more than
was approved is refused.

Two `network`-only providers also save a file as a side effect, under
params none of the capabilities names on its own (#604) — only a
document run by path may use them that way, the same rule `http`'s
`save_to` follows (#602): `comfyui`'s `image_output` (default `path`; see
[its params reference](#comfyui-params-reference)) and `s3`'s `mode: get`
with `path` (the LLM-callable tool, `plugins/s3_tool.py`, not the
[recorder `s3`](./recorders.md#s3) that persists run state). A
limited document's effect fails `cof check` when `params` alone already
show it writing — the default, any literal other than `base64`/`url`, or
`image_dir`/a `path` named there — and fails only at dispatch when a
profile switches the provider to one of them after that check, when
`params_json` overrides an otherwise-safe literal, or, for `s3`, when
`mode` isn't a literal at all (a template or `{from: ...}`) — `cof check`
only catches a literal `mode: get`, so a dynamic one reaches dispatch
unseen and is refused there instead; `cof check` cannot see
`params_json` itself, so an effect that relies on it alone for a safe
value fails at `cof check` too, as if unset. A bundled or library entry
can still write locally by running trusted: eject it first (`cof eject
<name>`) and run the copy by path. electricity doesn't implement either
provider yet, so it refuses both with the preview marker regardless.

A provider absent from every row needs no consent: it only reads its own
parameters and returns a value (`cel`, `math`, `regex`, `json`, `clock`, `hash`,
`uuid`, `base64`, ...).

**Result contract — one meaning for "this tool failed":** a tool effect
fails (`meta.error` set, `on_error` applies) exactly when the plugin raises,
or when it returns a result with `ok: false` without raising. Both paths
are equivalent; `on_error: fail` (the default) re-raises either way,
`skip`/`continue` record the error and leave `value: null`.

- **`meta.exit_code`** means a process exit code, and only that. For the
  plugins that wrap a binary/subprocess (`ffmpeg`, `shell`, `git`, `gh`,
  `ripgrep`, and the rest of that family) it's that process's exit code,
  and a non-zero exit fails the step unless `allow_nonzero: true`. A step
  that failed this way records the code too, with `meta.stdout` and
  `meta.stderr` left null; a step that failed without an exit code (a
  timeout, a binary that isn't there, a cancelled step) leaves it null. Every
  other plugin — including the HTTP-family, `mcp_client`, and the
  soft-outcome ones below — always leaves it `None`: it is never an HTTP
  status or a soft 0/1/2 flag.
- **`parse: json`** — `shell` and the plugins built on the shared
  subprocess base (`git`, `gh`, `ripgrep`, `docker`, `pytest`, and the rest of
  that family) accept `parse: json`: `value` is then the parsed JSON of
  stdout (an object, array or scalar) instead of the text, so a later
  `{from: prime.<name>.value.ok}` or CEL expression reads real types. The raw
  stdout stays on `meta.stdout`, unless
  [`runtime.state.parsed_stdout: drop`](#recording-parsed-stdout-runtimestateparsed_stdout)
  keeps it out of state. Empty or invalid stdout fails the effect, naming the exit code and
  quoting the first 200 characters of stdout; `meta.stdout`, `meta.stderr` and `meta.exit_code`
  still record the real values, also under `on_error: continue` — the same fields a *successful*
  run of the same tool always records. (A non-zero exit without `allow_nonzero` fails before
  stdout is parsed: it records `meta.exit_code`, and `meta.stdout`/`stderr` stay null.) Deeply
  nested stdout fails the same way, never as an uncaught recursion error. With
  `allow_nonzero: true` a non-zero exit's stdout is parsed the same way and `meta.exit_code`
  keeps the code. `parse: ""` is the same as omitting it (off) — a template that renders empty doesn't fail the effect. Any other `parse` value fails
  before the process runs.
- **HTTP-family plugins** (`http`, `web_fetch`, `webhook`, `linear`) fail
  (`ok: false`) on a 4xx/5xx response by default, with the status recorded
  on **`meta.status_code`**. The failure message (`meta.error`, and
  `meta.stderr`) includes a bounded, redacted excerpt of the response body
  when one is available — the JSON `error`/`message`/`detail` field, or
  the first ~500 characters otherwise — so a validation reason a provider
  sent back is visible without having to read `meta.raw.body` separately.
  Each has a `fail_on_error: false` param that restores the old
  always-succeeds behaviour — the response still lands on
  `value`/`meta.status_code`, it just doesn't fail the effect. `http` also
  fails on a redirect its `redirects` param refuses (see
  [Redirects](#secrets-in-http-headers-and-a-subprocess-tools-env)), and
  with `save_to` writes a 2xx body to a file instead of returning it (see
  [`save_to`](#saving-a-response-body-to-a-file-https-save_to)).
- **`systemone`** (typed decisions, see `docs/plugins/systemone.md`) fails
  and retries like the HTTP family: a 4xx/5xx response fails the effect with
  `meta.status_code` and a redacted body excerpt, and `meta.raw.error_kind`
  names the kind (`context_exceeded`, `unauthorized`, `too_large`, `invalid`,
  ...). It has no `fail_on_error`; it also fails an answer that does not match
  its question, and any redirect (never followed).
- **`web_search`** (see `docs/plugins/web_search.md`) fails on any answer that
  isn't a 2xx. A search that finds nothing succeeds, with an empty list.
- **`meta.warnings`** is a list of what you should know about a call that
  succeeded, each also logged; absent when there is nothing. `web_search`
  gives one when DuckDuckGo has no answer, and every tool gives one for a
  parameter that it ignores, if [`params_json`](#params_json) brought it.
- **Soft-outcome plugins** (`wikipedia`, `dns`, `port_check`,
  `validate_yaml`) keep `ok: true` regardless of outcome and report it on
  their own fields instead: a missing Wikipedia page or an NXDOMAIN lookup
  is `value: null`/`[]` plus a `raw` field naming why; a closed port is
  `value: false`; an invalid document from `validate_yaml` is
  `value.ok: false` (the document's validity, not the tool call's), with
  `value.errors` and `value.warnings` in the words of `cof check`
  ([the tool's page](wizard.md#the-validate_yaml-tool)). None of
  these are tool failures — check the field, not `on_error`.
- **`meta.raw`** is the plugin's own `ToolResult.raw` (the fields each
  plugin's own docs describe, e.g. `http`'s `raw.headers`, `web_fetch`'s
  `content_type`), redacted (`cli.redaction.redact` — credential-like keys,
  JWT/API-key-shaped strings, URL userinfo) and capped at 64 KiB serialized;
  an oversized `raw` is replaced with a `{_truncated, _original_bytes,
  _preview}` marker. Set for every tool effect that returned a result.
  **Prompt effects never set `meta.raw`** — only tool effects do.
- **`meta.params_rendered`** (the effect's rendered `params`, merged with
  any `params_json`) is redacted the same way before storage; the plugin
  itself still receives the real, unredacted values.
- **`meta.tokens_sent`/`meta.tokens_received`/`meta.cost_usd`** are set, the
  same fields a prompt effect uses, when the plugin's result reports a
  value that isn't `None` — absent otherwise, so a tool that spends no
  model usage gains no new meta keys. Only `agent` reports them today (its
  session's usage over every turn, see its own docs); `runtime.last_run.totals`
  and a running orchestration's live token counts include it like any other
  effect. A retried tool's `tokens_sent_total`/`tokens_received_total` sum
  every attempt the same way a retried prompt's do; the non-total fields are
  the attempt that decided the outcome, and usage an earlier, failed attempt
  spent still counts toward the total. `meta.tokens_cached_in`/
  `meta.tokens_cache_write`, right after `meta.tokens_received`, follow the
  same rule — set only when the session's own usage reported that count,
  `tokens_cached_in_total`/`tokens_cache_write_total` summing every attempt
  the same way, present only when at least one attempt reported one.

**Supported providers:**

| Provider | Description | Required inputs | Result value |
|----------|-------------|-----------------|--------------|
| `ffmpeg` | Run an ffmpeg command | `params.input` (path), `params.output` (path), `params.flags` (optional) | Output file path |
| `comfyui` | Generate an image via ComfyUI REST API | `prompt` (text), `model` (checkpoint filename) | Image path, base64, or URL |

**ffmpeg example:**
```yaml
- type: tool
  name: transcode
  provider: ffmpeg
  params:
    input: "{{prime.download.value}}"
    output: ./output/video.mp4
    flags: "-c:v libx264 -crf 23"
```

**comfyui example:**
```yaml
- type: tool
  name: generate_image
  provider: comfyui
  prompt: "a red apple on a wooden table, photorealistic"
  model: flux1-schnell-fp8.safetensors
  params:
    image_output: path
    image_dir: ./output/images
    width: 512
    height: 512
    steps: 4
```

##### comfyui params reference

<!-- params: comfyui -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `prompt` | text | **an error** | What the picture shows. It can also stand beside `params`, as the step's own `prompt`. |
| `model` | text | the one in your config; without one, it is needed | Which checkpoint to use, by the name of its file. It can also stand beside `params`, as the step's own `model`. |
| `negative_prompt` | text | an empty text | What the picture should not show. |
| `width` | whole number | `512` | How wide, in pixels. With a `reference_image` the picture is as large as that one. |
| `height` | whole number | `512` | How high, in pixels. |
| `steps` | whole number | `20` | How many times to work on the picture. More take longer. |
| `cfg` | number | `7.0` | How closely to follow the prompt. |
| `sampler_name` | text | `euler` | ComfyUI's name for the way to work on the picture. |
| `scheduler` | text | `normal` | ComfyUI's name for how much to change in each step. |
| `seed` | whole number | a different one each time | The same number gives the same picture again. |
| `reference_image` | text | starts from nothing | The path of a picture to start from. |
| `denoise` | number | 1.0, or 0.8 with a `reference_image` | How much to change the `reference_image`: from 0, not at all, to 1, everything. |
| `workflow` | mapping | one that fits the parameters above | A whole ComfyUI workflow of your own, as its API takes it. It is used as it is: `model`, `width` and the others then do nothing. |
| `image_output` | text | the one in your config, else `path` | What to give: `path` saves the picture and gives its path, `base64` gives the picture itself as text, `url` gives its address on your ComfyUI. One of `path`, `base64` or `url`. A document from a library, and a plan that a model makes during a run, can't save the picture. A document from a library has to say `base64`; a plan can also say `url`. |
| `image_dir` | text | the one in your config, else `./output/images` | The folder to save the picture in, somewhere in the working folder. A document from a library, and a plan that a model makes during a run, can't set it. |

<!-- /params -->

- **Trust (#604).** `image_output` defaults to `path`, which saves the
  image to `image_dir` — only a document run by path may use `image_output:
  path` (or leave it unset) or name `image_dir` at all; a limited document
  must pass `image_output: base64` or `image_output: url`, written exactly
  that way in `params`. `cof check` refuses anything else it can see there
  — the default, a template, or `image_dir` alone; only a `params_json`
  override of an otherwise-safe literal, or a profile that switches the
  provider to `comfyui` after the check, is caught later, at dispatch. A
  bundled or library entry that needs a local image can be ejected (`cof
  eject <name>`) and run by path instead. A document from a library only gets
  `base64`: a `url` would tell it where your ComfyUI is, so that step fails
  when it runs. electricity doesn't implement
  `comfyui` yet, so it refuses it with the preview marker regardless of
  this rule.

#### `cel`: a value computed with CEL

The `cel` tool evaluates one [CEL](#cel-expressions) expression and writes
its result to `prime.<name>.value`, converted to JSON. Use it to filter or
deduplicate a list, look a key up in a map with a default, or pick the later
of two timestamps, without a script step or an `if` whose two branches each
set a literal.

```yaml
- type: tool
  name: open_ids
  provider: cel
  params:
    expr: "state.prime.items.value.filter(i, i.status == 'open').map(i, i.id)"
    schema: {type: array, items: {type: string}}
```

| Param | Type | Required | Default | Meaning |
|-------|------|----------|---------|---------|
| `expr` | string | yes | — | The CEL expression |
| `strict` | bool | no | `false` | An unset `state.` path whose read decides the result fails the effect instead of giving `null`, as [`strict`](#strict-true--when-absent-state-must-not-pick-a-branch) does for `if` |
| `schema` | object | no | — | A JSON Schema the result must match; a mismatch fails the effect, naming each mismatch (`cel: the result does not match params.schema: 1: 'two' is not of type 'integer'`) |

- **Bindings.** The expression sees what an `if` at the same position sees:
  `state.input`, `state.prime`, `state.runtime`, and inside a loop body the
  loop's `each.as` binding and `state.iter` (see
  [CEL scoping](#cel-scoping-what-statekey-may-name-at-each-nesting-level)).
- **The value.** Lists, maps, strings, numbers, booleans and `null` as they
  are; a map keeps its key order, and a map key that is a number or a boolean
  becomes its JSON text (`"1"`, `"true"`). A timestamp becomes an ISO 8601
  UTC string (`2026-01-02T03:04:05Z`, with a fraction of a second only when
  it has one) and a duration an ISO 8601 duration (`PT1H30M`, `PT1.5S`,
  `-PT1M30S`). A type is its name: `type(state.input.b)` gives `bool`. A result
  with no JSON form (bytes, a non-finite number) fails the effect.
- **An unset path.** Without `strict`, an unguarded `state.` read that is
  unset and decides the result makes the value `null` and logs a warning
  naming the path, as an `if` does; `has()`, `?:`, `&&`/`||` and `all`/`exists`
  guard a read the way CEL defines those constructs. `== null` and `!= null`
  [have an answer](#cel-null).
- **Literal params.** `cof check` parses `expr` and checks the names it reads
  like any other CEL in the document, so the params are never
  Mustache-rendered and never read `{from: ...}`; `params_json` and any param
  other than these three are `cof check` errors.
- **Pure.** It does no I/O, needs no [capability](#tool), and ignores
  `timeout_ms`. `meta.raw` is `{expr}`. A finished `cel` step is not
  evaluated again on [`--resume`](#resuming-a-run-cof-run---resume), like any
  other finished effect.

#### `ask`: a question to a person

The value of an `ask` step is a person's answer: to one `question`, or to a form
with `fields`. The run shows the question in its terminal and waits, and `cof
answer` answers it from another one. You can also give the answers when you start the
run, in a file (`cof run --answers answers.yml`) or over stdin (`echo publish | cof run
release.yml`), or let every question take its `default` (`--no-ask`).

```yaml
- type: tool
  name: approve
  provider: ask
  params:
    title: "Release notes for {{input.version}}"
    details: "{{{prime.draft.value}}}"
    fields:
      what:
        question: What should happen with these notes?
        options:
          - {value: publish, label: Publish, description: Uploads the files.}
          - {value: stop, label: Stop Here}
        default: stop
      why:
        question: "Why not?"
        required: false
        when: "what == 'stop'"
```

<!-- params: ask -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `question` | text | see below | What to ask. The answer is the value of the step. |
| `fields` | mapping | see below | A form with 1 to 100 fields. The value of the step has the answer to each one under its name. |
| `title` | text | the `question`, or the name of the step | One line above the form. |
| `details` | text | nothing | A text to read before answering, over several lines. |
| `countdown` | text or true or false | `false` | How long to wait for a person before the defaults count: `90s`, `20m`, `2h`, `1h30m`, `1d`, or `true` for an hour. Without it, the run waits as long as it takes. |
| `type` | text | the type of the `options`, else `string` | What kind of value the answer is. `array` is a list, for more than one answer. One of `string`, `integer`, `number`, `boolean` or `array`. Only with `question`. |
| `options` | list | nothing | What to choose from, 1 to 1000: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false. Only with `question`. |
| `other` | true or false | `false` | Allows an answer of one's own, too. It can't be a text, so a template can't give it. Only with `options`. |
| `order` | true or false | `false` | Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`. It can't be a text, so a template can't give it. Only with `type: array`. |
| `lines` | whole number | nothing | How many lines there are to write a text in, 1 to 50. Not with `options`. Only with `question`. |
| `min` | number | nothing | The least that a number can be, or the fewest entries of an `array`. Only with `question`. |
| `max` | number | nothing | The most that a number can be, or the most entries of an `array`. Only with `question`. |
| `format` | text | nothing | What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`. One of `date`, `time`, `date-time`, `file` or `folder`. Only with `question`. |
| `default` | anything | nothing | The answer when nobody gives one. It has to be one that the field takes. Only with `question`. |
| `required` | true or false | `true` | Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`. It can't be a text, so a template can't give it. Only with `question`. |

Exactly one of `question` or `fields` has to be there.

You choose the names in `fields`. Under each name there can be:

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `question` | text | the field's name | What to ask. |
| `type` | text | the type of the `options`, else `string` | What kind of value the answer is. `array` is a list, for more than one answer. One of `string`, `integer`, `number`, `boolean` or `array`. |
| `options` | list | nothing | What to choose from, 1 to 1000: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false. |
| `other` | true or false | `false` | Allows an answer of one's own, too. It can't be a text, so a template can't give it. Only with `options`. |
| `order` | true or false | `false` | Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`. It can't be a text, so a template can't give it. Only with `type: array`. |
| `lines` | whole number | nothing | How many lines there are to write a text in, 1 to 50. Not with `options`. |
| `min` | number | nothing | The least that a number can be, or the fewest entries of an `array`. |
| `max` | number | nothing | The most that a number can be, or the most entries of an `array`. |
| `format` | text | nothing | What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`. One of `date`, `time`, `date-time`, `file` or `folder`. |
| `default` | anything | nothing | The answer when nobody gives one. It has to be one that the field takes. |
| `required` | true or false | `true` | Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`. It can't be a text, so a template can't give it. |
| `when` | text | it is always asked | An expression in CEL that reads the fields before this one by their names, such as `what == 'change'`. When it is false, the field isn't asked, and its answer is `null`. |
| `page` | text | nothing | The name of the page that the field is on, for a form with several pages. |

An entry of `options` can be a mapping, with:

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `value` | anything | **an error** | What the answer is when this one is chosen: a text, a number, or true or false. |
| `label` | text | the `value` | What the person sees. |
| `description` | text | nothing | A sentence that says more about it. |
| `preview` | text | nothing | A longer text to look at before choosing, over several lines. |

<!-- /params -->

- **Checked before the run.** An unknown key, a default that isn't among the
  options and the like are errors of `cof check`, each at its line. What a
  template or a `{from: ...}` gives is checked when the step runs.
- **Not on the step:** `timeout_ms`, `retries`, `group`, `prompt` and `model`.
- **The file of `--answers`** has the path of a step and its answer
  (`prime.approve: {what: publish}`). Without pass numbers a path stands for
  every pass; a list has one answer for each time that the question is asked.
- **`--no-ask`** doesn't start a run in which a question has neither a default
  nor an answer, also in the documents that it uses.
- **stdin** has one answer in each line, for the next question: the line as it is
  for `question`, a JSON object for `fields`. `--answers` and `--no-ask` count
  first, and a terminal isn't read. A line that isn't a valid answer fails the
  step, and isn't used again. Branches that run at the same time take their lines
  in the order in which they happen to ask: use `--answers` there. In a document
  that asks, or whose plans may, the programs that other steps start get an empty
  stdin.
- **After these three, a person.** The run waits as long as it takes, or as long as
  `countdown` says: then the defaults are the answer, and without a whole default the
  step fails. Whoever types stops the clock for 5 minutes. In a terminal the question is
  a form, or plain text with `CIRCUITRY_FORMS=plain`. Without a terminal, a
  line on stderr says what waits. Give a run that nobody watches `--no-ask`,
  `--answers` or a `countdown`.
- **While it waits,** other branches go on, and the question takes no place of
  `runtime.max_concurrency` or a group. Ctrl-C stops the run at once. A
  [hangup](#resuming-a-run-cof-run---resume) doesn't: the question stays open for `cof
  answer`. SIGTERM, a crash and a restart of the computer [put the run
  aside](./plugins/ask.md#after-a-restart): it goes on once somebody has answered. The
  answer counts only if the run goes on in the very step that asked. In a loop without a
  name it doesn't, because that begins again: give a loop that asks a name.
- **Who can answer.** The questions are files in a folder that only you can open:
  `CIRCUITRY_QUESTIONS_DIR`, else `circuitry/questions` in `XDG_STATE_HOME`, else
  `~/.local/state/circuitry/questions`. If others can open it, the step fails. A step of
  a run can't use `cof answer`.
- **On record:** `meta.question` (`id` and `asked_at` if it waited for a person,
  `answered_at`, `from`, `waited_ms`), the lines `ask` and `answer` in
  [`--events`](#watching-a-run-cof-run---events), and `paused_s` in
  `runtime.last_run.totals`: the seconds in which a question was open and nothing else
  worked. Answers are saved with the run, so there is no field for a password.
- **A plan that a model wrote** may ask only with a literal `allow_tools: [ask]`:
  see [Generated documents and tools](#generated-documents-and-tools).

See [`ask` tool](./plugins/ask.md) for all of it.

#### Secrets in `http` headers and a subprocess tool's `env`

A credential belongs in host configuration, not in a document's data flow.
Define it once under `runtime.secrets` in config.json, or in the `runtime:`
block of a document run by path (below), as one of:

| Kind | Shape | The value |
|------|-------|-----------|
| Keychain | `{keychain: {service, account?}}` | the macOS Keychain item, read with `security find-generic-password -w -s <service> [-a <account>]` |
| Command | `{command: [argv...]}` | the command's stdout, trimmed, e.g. `["gh", "auth", "token"]` |
| Environment | `{env: NAME}` | the variable `NAME` of the `cof` process |

```json
{"runtime": {"secrets": {
  "github": {"command": ["gh", "auth", "token"]},
  "billing": {"keychain": {"service": "billing-api", "account": "ci"}}
}}}
```

A definition holds no secret, only where to read one, so a document run by
path may define its own, and a project's orchestrations then run on a new
checkout without an edit to config.json:

```yaml
runtime:
  secrets:
    github: {command: [gh, auth, token]}
```

Its entries are added to the host's by name (the host's other secrets stay
usable in the run), and one with a host secret's name replaces that
definition for the run, like any host setting a trusted document applies.
The "Applied host settings" line names each as `runtime.secrets.<name>`,
never its definition. A `use: path:` child runs on its parent's settings, so
it resolves the root document's definitions. A limited document's
`runtime.secrets` is ignored like its other host keys, and one that names a
secret is refused before anything runs (see **Trust** below).

Then name it with `{secret: <name>}`, optionally with `prefix:` (literal text
put before the value, never rendered), in exactly two places: as a value in
an `http` effect's `params.headers`, and as a value in a subprocess tool's
host `env` (`runtime.plugins.<name>.env`, see
[Binary tools](./plugins/binary-tools.md)):

```yaml
- type: tool
  name: issues
  provider: http
  params:
    url: "https://api.github.com/repos/{{input.repo}}/issues"
    headers:
      Authorization: {secret: github, prefix: "Bearer "}
```

- **Resolved at dispatch, never earlier.** Each tool effect's attempt
  resolves it as it dispatches (once per effect, retries included). A
  secret that is not defined, a command that fails, or a value that is empty
  or holds a line break fails the effect with an error naming the secret,
  never anything its command printed (`secret 'github': its command exited
  with status 1.`); it is not retried.
- **The value stays out of every record.** It never appears in `params`,
  `meta.params_rendered` (which shows `Bearer [secret:github]`), `meta.raw`,
  an error, the events stream or a log. A response body, a response header,
  a process's output or an error text that echoes it is saved with it
  replaced by `[secret:<name>]` (`<prefix>[secret:<name>]` where the prefix
  precedes it).
- **Literal only.** Only a `{secret: ...}` the document writes in
  `params.headers` itself is resolved: one that arrives through
  `params_json` or a `{from: ...}` value fails the effect, and one anywhere
  else in `params`, or in another tool's params, is a `cof check` error.
- **What reads as a reference.** In an `http` header value or a host `env`
  value, any mapping with a `secret` key is one, and must be well-formed.
  Anywhere else in `params`, only a mapping whose keys are `secret` plus,
  optionally, `prefix`, with a string `secret`, is one (the
  [`{from:}` rule](#params-by-reference)). Any other mapping, such as a `json` body
  `{secret: "{{input.key}}", response: "..."}` or a schema with a `secret`
  property, is passed through literally, as before. To pass a literal one-key
  `{secret: ...}` object, use `params_json`.
- **Trust.** Only a trusted document (one run by path, see
  [File Structure](#file-structure)) may name a secret. A limited document —
  a library entry run by name, an MCP or REST run, a `use: ref:` or inline
  child, a reflector or decomposition plan — that names one fails before
  anything runs. `cof check` lists the secrets a document names, each with
  where it is defined for the run: `host` (config.json), `document` (the
  document's own `runtime.secrets`, which wins over the host's) or
  `not defined` (`Secrets: billing (host), github (document)`; `--json` adds
  `secret_sources`, by name).
- **`cof check` on a root also lists what its `use: path:` children name**
  (#611), recursively, as far as the compiler resolves them: a `path:`
  child inherits its parent's trust, so its own `{secret: ...}` resolves
  from the root's `runtime.secrets` exactly as an actual run would, and
  `cof check` shows it that way, naming the child and, apart from the
  secrets list with a semicolon rather than its comma, printed relative to
  the root's own folder when it is inside it
  (`Secrets: billing (host), github (document; named by child.yml)`;
  `--json` adds `secret_children`, the resolved path of every child naming
  each secret, by name). A secret both the root and a child name is listed
  once, with `root` and the child both in `secret_children`
  (`z (document; named by root, flows/child.yml)`). The deprecated
  `orchestration:` field, like `use: ref:`, is always limited once it
  falls back to the library, so a secret it names there is never listed
  this way — one that names a secret anyway is still refused when it
  actually runs, the same as any other limited document, and that refusal
  does fail the root's own check (see [What `cof check` and `cof run`
  reject](#what-cof-check-and-cof-run-reject) above, #832). Checking a document on its own (not
  through a root's walk) keeps this view unchanged — its own definitions
  only — but adds a one-line hint on a `not defined` secret: a parent that
  runs it as a `use: path:` child may define it after all.
- **electricity** resolves `runtime.secrets` and `{secret: ...}` the same
  way: the Keychain, a command or an environment variable, at dispatch, with
  the same error texts, caching and trust rule. A limited document (a
  `use: inline` child, or one resolved through a limited parent) that names
  one, including through a rendered `params_json` only that effect's own
  dispatch can see, fails the same way `cof check`/`cof run` do.

**Redirects (`http`'s `redirects`).** Python's HTTP client follows a
redirect with the same headers, which would send a bearer token to whatever
host the redirect names (an attachment URL that redirects to a storage
host, say). `redirects` decides:

| Value | A redirect |
|-------|-----------|
| `follow` | followed with the same headers, as before |
| `never` | not followed; any 3xx response fails the effect like a 4xx (`HTTP 302: Found: redirect not followed (redirects: never)`) |
| `strip_auth` | followed only to `https`: with every header to the same origin (scheme, host and port), and without `Authorization` or a header that came from a secret to any other. A redirect to `http` is not followed and fails the effect like a 4xx (`... redirect not followed (redirects: strip_auth follows https only)`) |

The default is `strip_auth` when a header came from a secret and `follow`
otherwise. `fail_on_error: false` turns a refused redirect back into a
success, the 3xx response on `value` and `meta.status_code`, as it does for
a 4xx.

#### Proxy, ports and schemes (`http`, every curl-based adapter, `cyberdiner`, `systemone`)

Circuitry decides the proxy itself, on both engines, for every surface
that makes an outbound request: the `http` tool, every curl-based
adapter and tool (`ollama`, `openai`, `openai`-compatible providers,
`anthropic`, `replicate`, `watsonx`, `web_search`, `weather`, and
`comfyui`'s JSON calls), the `cyberdiner` adapter, and the `systemone`
tool for a non-loopback `base_url` — never curl's or urllib's own
environment reading:

- An `http://` URL uses `http_proxy`, lowercase only; uppercase
  `HTTP_PROXY` is never read. An `https://` URL uses `https_proxy`, then
  `HTTPS_PROXY`. Either falls back to `all_proxy`, then `ALL_PROXY`.
- `no_proxy` (then `NO_PROXY`) is a comma-separated list: `*` bypasses
  everything; a named entry matches a host exactly or as a domain suffix
  (a leading dot is optional); an IP entry matches only that exact IP
  (never by suffix, and CIDR is not supported; a bracketed IPv6 entry,
  `[::1]:8080`, is not supported either way); a `host:port` entry (the
  host part not itself an IP) matches only that host on that exact
  port — a URL naming no port of its own still has one implicitly (80
  for `http://`, 443 for `https://`), so `example.com:443` matches a
  portless `https://example.com/`.
- A proxy value with no `scheme://` prefix means `http://`; a proxy value
  naming no port (or an empty one) uses port 80 explicitly — never curl's
  own default of 1080. Userinfo in it becomes `Basic` proxy
  authentication whenever a user is present, an empty password included;
  it is percent-decoded first. Any other proxy scheme is refused.
- `systemone` never proxies a loopback `base_url` (`localhost`,
  `127.0.0.0/8`, `::1`) at all, whatever the environment says — its own
  rule, since it always talks to a local service; a non-loopback one
  (`allow_remote: true`) follows every rule above like any other surface.
- Neither engine reads macOS's (or any other OS's) own system proxy
  settings — only these environment variables.

A port is parsed strictly wherever a URL is parsed — the `http` tool's own
`url`, an adapter's `base_url`, a proxy value: after the host (or after `]`
for an IPv6 literal) comes `:` and one or more ASCII digits, a value from 1
to 65535; an empty port means the scheme's own default. Anything else
(`+9`, `0_9`, ` 9`, `0`, `65536`, non-digits) is refused before any
request, naming the URL with any userinfo removed.

The `http` tool, every curl-based adapter's error and preflight `host:`
text, and cyberdiner's, systemone's and surrealdb's own errors each
apply one more rule first when they name a request URL. The authority is
the text right after `scheme://`, up to the first `/`, `?` or `#`: when
it contains an `@`, everything before its last `@` is removed. When an
`@` comes later instead — in the path, query or fragment — and a `:`
appears anywhere between the start of the authority and that later `@`,
the whole span up to it is removed too, the same way
(`http://alice:secret/x@host`, a password hidden behind a `/`). An `@`
with no such `:` before it is left alone — an ordinary path like
Mastodon's `/@user` is never mistaken for a hidden credential, and the
real host is still named. Either way, a credential-like query parameter
(a key containing `key`, `token`, `secret`, `auth`, `password` or `pwd`)
has its value replaced with `%2A%2A%2A`; nothing else about the URL
changes — no percent-decoding, no re-encoding, no case change.

Every other surface that names a configured or requested URL applies
the same rule, through the one shared function each engine has for it.
The `runtime.effective_settings` snapshot (`--out`, `--json`,
`--live-state`, `last-run.json`; of a library document's run, only the
settings that such a document may set itself) applies it to a string under a URL key
(`url`, `base_url`, `api_base`, `endpoint`, `expo_url`, `proxy`, any key
ending in `_url` or `_proxy`, at any depth), keeping a `***REDACTED***@`
marker (and that same marker for a masked query value) instead of
removing the credential outright, so a reader can see one was there. An
ordinary string not under a URL key is never touched by this rule at
all. `cof`'s verbose progress labels, `cof doctor`/`cof setup`'s
detection table, a library source's fetch errors, the `rss` tool's
fetch error, and `comfyui`'s own scheme refusal all redact rather than
echo a configured URL raw; and a library/SDK exception's own text
(`webhook`, `web_fetch`, `mcp`, `surrealdb`, and a curl-backed adapter's
response-body excerpt) has any URL found inside it scrubbed the same
way before it reaches a failure message.

The `http` tool refuses any scheme other than `http`/`https` — before any
I/O and before touching any local file (so a `file://` URL is never read
as one, and a `data:`/`ftp://` URL is never decoded/fetched either) — and
so does a followed redirect target, whatever its scheme (not only
`ftp://`). A curl-based adapter's `base_url` gets the same refusal: curl
would otherwise attempt a scheme electricity's own transport never
speaks.

#### Saving a response body to a file (`http`'s `save_to`)

`http` decodes a body as text. To download a binary file, an image or an
archive say, name a file with `save_to`: a 2xx body is written to it as raw
bytes, never decoded, and never kept in state.

```yaml
- type: tool
  name: attachment
  provider: http
  params:
    url: "{{input.attachment_url}}"
    headers:
      Authorization: {secret: github, prefix: "Bearer "}
    save_to: "downloads/{{input.name}}"
```

| Param | Default | Meaning |
|-------|---------|---------|
| `save_to` | — | a relative path: against `within` when given, otherwise against the run's working directory |
| `within` | — | an absolute directory, written literally or as `{from: input.<name>}` (as for [prompt files](#prompt-files-file-path)), never set by `params_json` |
| `overwrite` | `false` | replace an existing file |
| `max_bytes` | `104857600` (100 MiB) | the largest body it writes |

- **`value`** is `{path, bytes, sha256, content_type, status}`: the absolute
  path written, the body's size and SHA-256, and the response's
  `Content-Type` and status. `meta.raw` has no `body`, and no record (state,
  events, logs, an error) holds any part of a saved body.
- **Where it may write.** After symlinks are resolved, the file must be
  inside its base (`within`, or the working directory): `..` out of it, or a
  symlinked directory that leads out of it, is refused. Missing directories
  inside it are created, each checked the same way. A target that is a
  symlink or a directory is refused, even with `overwrite: true`, and an
  existing file is refused without it. Each of these fails the effect
  before any request is sent.
- **Size.** A body over `max_bytes` fails the effect: at once when the
  response declares a larger `Content-Length`, otherwise while it is read.
- **No partial file.** The body is written to a temporary file next to the
  target and moved into place only once it is complete, so a failure (over
  `max_bytes`, a connection lost mid-body, a timeout, an interrupt) leaves
  neither the target nor the temporary file. A connection lost mid-body is
  retried like one lost before the response.
- **A non-2xx response writes nothing.** It fails the effect with the usual
  text excerpt of the body in `meta.error`; with `fail_on_error: false` the
  effect succeeds with `value` `{path: null, bytes: 0, sha256: null,
  content_type, status}`. A refused redirect is the same.
- **Unchanged otherwise.** `redirects` and `{secret: ...}` headers work as
  above; `parse` must be `auto` (or unset), and anything else is a
  `cof check` error.
- **Trust.** Only a document run by path may name `save_to` or `within`. A
  limited document that names `save_to` (in `params`, with `{from: ...}`, or
  through `params_json`) fails `cof check` and is refused before it runs;
  one whose `params_json` only produces the key when rendered fails that
  effect at dispatch, as does one a profile switches to `http`. That is why
  `save_to` needs no [capability](#tool) of its own: `http` stays
  `network`, and a document that capability consent asks about cannot save
  a file, unless the host sets `trust_orchestration_runtime` (which trusts
  every document, so a library entry may then name `save_to` and its
  consent asks about `network` only).
- **electricity** saves a response body the same way: `within`, `overwrite`
  and `max_bytes` with the same texts, streamed to a temporary file next to
  the target and moved into place only once complete, so a failure
  (including over `max_bytes`) leaves no file. A limited document's
  `save_to`/`within` fails at dispatch the same way `cof check`/`cof run`
  do, including through a rendered `params_json` only that effect's own
  dispatch can see.

#### Recording parsed stdout (`runtime.state.parsed_stdout`)

With `parse: json`, a step saves its stdout twice: parsed on `value` and raw
on `meta.stdout`. A run with many such steps carries every one of them twice
in `--out`, `--live-state`, `--resume` and persistence.
`runtime.state.parsed_stdout` decides what a parsed step keeps:

| Value | A step whose stdout parsed |
|-------|----------------------------|
| `full` (default) | `meta.stdout` holds the raw text, as before |
| `drop` | `meta.stdout` is `null`; `meta.stdout_chars` (its length in Unicode code points) and `meta.stdout_sha256` (the lowercase hex SHA-256 of its UTF-8 bytes) describe it |

```yaml
runtime:
  state:
    parsed_stdout: drop
```

`value` is the same either way. A failed parse records the real raw stdout on `meta.stdout`
(the error also quotes its first 200 characters) rather than a parsed value, so there is
nothing for `drop` to apply to: a failure is recorded the same way under either setting, and
a step without `parse: json` keeps its stdout under both values. A document that reads a parsed step's
`meta.stdout` should keep `full`. Like `record_children` and
[`prompt_sent`](#recording-the-prompt-text-runtimestateprompt_sent), the key
sits under `runtime.state`, so it applies however the document arrives
(config, or the document's own `runtime:` block). A document's
`runtime.state` block replaces the config's whole `state` block, so a document
that wants several of these keys sets all of them. `cof check` rejects any
other value, naming `runtime.state.parsed_stdout`. `--resume` reuses a
finished step's saved record as it is, so it works on a state written with
`drop`.

#### `params_json`

`params:` values are Mustache-rendered to **strings** — fine for scalars, but
there is no way to write a static YAML template for an array or object whose
shape depends on a prior step (e.g. a list of ticker symbols an earlier
effect produced). `params_json` closes that gap: its value is a Mustache
template rendered to text and then parsed as JSON, and the resulting
object is deep-merged over `params` (its keys win on conflicts). This keeps
`params` for the parts of the call that are known upfront and reserves
`params_json` for the parts that have to be assembled at runtime.

A prior step's list/object value can be a native Python list/dict already in
state (e.g. from an `array`/`object` prompt, the `json` plugin's parse/
extract, MCP `structuredContent`, a `surrealdb` result, or a loop `each.as`
item) — splicing it in renders it as JSON text (see [Mustache Template
Interpolation](#mustache-template-interpolation)), the same as it would
anywhere else. It can also be a string that already holds JSON text; that
string is spliced in verbatim. Either way, use `{{{...}}}` (triple-stache) so
the value is not HTML-escaped, since `params_json` parses the whole rendered
template as JSON. Only splice a *whole* JSON value this way — a bare scalar
like `{{{input.name}}}` inside a JSON string literal breaks if the value
contains a `"`, `\`, or newline; put scalars under `params:` instead and
reserve `params_json` for array/object values.

Building a real array for an MCP tool call, from a list a previous step
computed (`prime.symbol_list.value` holding e.g. `'["AAPL","MSFT","TSLA"]'`):
```yaml
- type: tool
  name: get_equity_quotes
  provider: mcp
  params:
    server: robinhood
    tool: get_equity_quotes
  params_json: '{"arguments": {"symbols": {{{prime.symbol_list.value}}} }}'
```
This sends `arguments.symbols` as a JSON array in one call instead of one
`mcp` effect per symbol.

Building a nested object for a `surrealdb` `create`, from a JSON object a
previous step assembled (`prime.person_json.value`):
```yaml
- type: tool
  name: save_person
  provider: surrealdb
  params:
    mode: create
    table: person
  params_json: '{"data": {{{prime.person_json.value}}} }'
```

A `params_json` that fails to render to valid JSON, or renders to something
other than a JSON object, is a hard error (not silently ignored) — it is
treated like any other tool-effect failure and follows the effect's
`on_error` policy. So is one that brings a parameter that the tool refuses:
see [Checked before the run](#tool-params-checked).

A handful of keys are security boundaries a plugin enforces — today, only
`shell`'s `allowed_commands` — and `params_json` may never set one: setting
it there is a hard error even when the rest of the rendered JSON is valid,
because `params_json` is runtime-built and can carry model-generated content
(an LLM's own output feeding back into what commands it is allowed to run).
The same key is also rejected in `params:` itself when any of its string
entries is still a Mustache tag (e.g. `allowed_commands: ["{{cmd}}"]`)
rather than a plain, written-down value — only a literal list counts. See the
[threat model](./threat-model.md#2-tool-shell-out).

---

### `use`

Runs another orchestration as an isolated sub-step. State is fully isolated: declared `inputs` are passed in as initial state; the parent does not see the child's working state directly. Outputs land at `prime.<name>` according to the namespacing mode (see below).

Isolated state, shared observation: the child's effects are reported to the parent run's observers — the TUI, every recorder's `on_effect_start` / `on_effect_complete`, and `cof run --events <file>` — at paths namespaced under the use node (`prime.<name>.<child_effect>`, nesting further for a `use` inside a `use`). `--live-state` shows a still-running child effect the same way it shows a running chain leaf — within the mirror's usual coalescing interval, even though the child runs in its own isolated store until it merges — and what actually lands in parent *state* is still exactly what the namespacing mode below says: in declared-outputs mode, a child effect visible there while it runs is gone again once the `use` finishes, unless `record_children` keeps it (see below).

Config inheritance: the child executes with the exact same resolved `runtime.*` config as the parent run — adapters, tools (including MCP servers), complexity settings — never re-resolved from disk. The child's own `runtime:` and `plugins:` keys are not read at all, so a composed child can change even less than a root document can. The one case that can still surprise you: when the top-level document itself declares `runtime.complexity` or `runtime.state`, that block replaces the config's block wholesale (see [File Structure](#file-structure)), so restate every field you still need rather than overriding part of it.

**State output path:** `prime.<name>.value` (declared-outputs mode) or `prime.<name>.<child_effect>.value` (full-namespace mode)

**`meta.child_errors`:** `null` when nothing was swallowed, otherwise a list of `{path, error}` for every effect anywhere in the child's tree whose own `on_error: skip`/`continue` absorbed a failure, at any depth (through further `use:` effects too), each `path` relative to the child's root. Check it when the mapped output alone can't tell a real failure from an intentionally degraded result.

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"use"` | yes | — | |
| `name` | string | yes | — | Pattern `^[A-Za-z_][A-Za-z0-9_]*$` |
| `ref` | string | * | — | Library lookup across configured sources. Bare (`utilities/critique`) or source-qualified (`hub:utilities/critique`) |
| `path` | string | * | — | Filesystem path: absolute, or relative to the folder of the document that names it, or else to the working directory |
| `inline` | string | * | — | Mustache template that renders to orchestration YAML at runtime |
| `orchestration` | string | * | — | **DEPRECATED** — use `ref` or `path` instead. Still accepted; emits `DeprecationWarning` |
| `validate` | bool | no | `true` | Check the child — `inline`, `path` or `ref` — the way `cof check` checks a file (schema, near-miss keys) before it runs. `false` skips that; a repeated key is still an error |
| `inputs` | object | no | `{}` | Map of name → value passed to child as initial state. String values are Mustache-rendered; `{from: <path>}` passes the value at that path unchanged (see [Inputs by reference](#inputs-by-reference)) |
| `outputs` | object | no | — | Declared outputs — see [Outputs](#outputs). When present, switches to declared-outputs mode |
| `retries` | object | no | — | `{max_attempts, backoff_ms}`. A retry re-runs the **whole child orchestration** from scratch — same shape, default and backoff curve as a prompt's/tool's `retries`: `backoff_ms: 0` means no wait between attempts, and a missing `backoff_ms` is the default of 1000 ms. `meta.created_at`/`meta.retries_used` follow the same rule too: `created_at` is the first attempt's start, and `retries_used` is set on success or failure alike, absent (not `0`) when the first attempt is also the last. When more than one attempt ran, `meta.attempts` keeps every one; see [Every attempt](#every-attempt-metaattempts) |
| `expect` | string or object | no | — | Output check, run after a successful child run, over this effect's own mapped `value`/`meta` plus `state` — same shape as a [tool's `expect`](#tool-expect); a failed check is retried under `retries` like any other failure (`backoff_ms: 0` means no wait between attempts; a missing `backoff_ms` is the default of 1000 ms) |
| `on_error` | string | no | `fail` | `fail`, `skip`, `continue` |
| `label` | string | no | — | Mustache template rendered when this use starts, against the same context the child's own inputs render against — see [Labelling an effect](#labelling-an-effect) |
| `resume` | string | no | `continue` | `continue` or `restart`: what [`cof run --resume`](#resume-restart) does with this `use` when its saved node did not finish without error. `continue` continues inside its child when the saved state holds the child's record; `restart` always runs the child from its start in a fresh state. A finished one is skipped either way. |
| `description` | string | no | — | |
| `allow_tools` | array of string | no | `[]` | Literal list of tool provider names a generated inline child may use beyond what this document already uses itself, statically. Only applies when `inline`'s structure only exists because it was rendered (e.g. `inline: "{{{prime.plan.value}}}"`) — an author-written `inline` whose structure is literal, with only scalar values templated in, is unaffected. Must be a literal list of plain strings naming known providers — a Mustache template, a `{from: ...}` reference, or an unknown name is a `cof check` error. `sql` is every kind of database; without it, the plan may use the kinds that this document uses. See [Generated documents and tools](#generated-documents-and-tools). |

\* Exactly one of `ref` / `path` / `inline` / `orchestration` must be present.

**Reference fields:**

- **`ref`** — library lookup across every source configured in [`runtime.library.sources`](./library-sources.md). With the default configuration (curation only) a slash-delimited name resolves under `src/circuitry/curation/`: `ref: utilities/critique` → `src/circuitry/curation/utilities/critique.yml`. With more sources configured, refs come in two forms:
  - **Bare** — `ref: utilities/critique` searches sources in precedence order and takes the first match. If more than one source matches, the run logs a warning naming the others.
  - **Source-qualified** — `ref: hub:utilities/critique` resolves in exactly the source named `hub` and never falls through to another source. A colon only qualifies when the prefix names a configured source, so a value like `C:/tmp/orch.yml` is never mistaken for one.
- **`path`** — filesystem path. Use this for orchestrations that aren't in the curation library (e.g. project-local helpers). An absolute path is taken as it is. A relative one is looked for in the folder of the document that names it, and only if there is no such file, in the working directory. (A library document takes a file of its own from either place before any of yours.) So a document runs the same files wherever you start it, as long as they are beside it. A child's own `path` leads from the child's folder. If there are two different files, `cof check` and the run warn about it: ``use 'tests': 'tests.yml' is beside agent/bug.yml and in the working directory. The run takes agent/tests.yml.`` (About a `path` in the text of an `inline:` child, only the run does.) To get the other one, write a path that leads to it from the document (`../tests.yml`). `meta.resolved_path` says which file it was. The older `orchestration` looks for a file in the same order, and then in the library.
- **`inline`** — Mustache template that renders to YAML at runtime. The template typically references a prior prompt's structured output (`{{prime.plan.value}}`) and is fully validated against the schema before execution unless `validate: false`. Its tags that name a step of the child are filled in while the child runs, see [The tags of an `inline:` child](#the-tags-of-an-inline-child).
- **`orchestration`** — **deprecated**. Functionally a hybrid of `path` and `ref` with a fallback chain. Existing files still work but emit a deprecation warning at compile time. Migrate to `ref` (for library entries) or `path` (for filesystem references).

#### The tags of an `inline:` child

The text of an `inline:` child is a template of the document around it, and its steps have templates of their own. A tag in it is filled in once, at one of two times:

| The tag names | Filled in | From |
|---|---|---|
| a step of the child, at its path in the child (`{{prime.facts.value}}`, `{{prime.group.step.value}}`, `{{prime.loop.prev.step.value}}`, `{{facts.value}}`, `{{> facts}}`, also as a section), or what a loop of the child binds (its `as` name, `iter`) | when the step runs that has the tag | the child's own state |
| anything else | before the child starts | the document around it |

```yaml
- type: use
  name: answer
  inline: |
    effects:
      - type: prompt
        name: facts
        template: "List the facts in: {{input.text}}"      # the parent's input
      - type: prompt
        name: reply
        template: "Answer with these: {{prime.facts.value}}"  # the child's step
```

- **A name that both have means the child's step**, and a warning says so once per run of the effect: ``Use 'answer': {{prime.facts.value}} names a step of the child and one of the document around it; the child's own counts. Rename one of them to read both.``
- **A value is never a tag.** What is put in before the child starts stays text: a `{{...}}` in an input or in a model's reply is not looked up in the child's state, also not when it writes its braces as an escape that YAML reads (`\x7b`). The one exception is a value that is the document itself (`inline: "{{{prime.plan.value}}}"`), or steps or fields of a step in it, whose tags are the child's. Where the value stands in the text decides that, not what is in it. If its place can't be told, it is text; so are all values on lines of their own, where more than 50 such places would have to be tried. Two values on lines of their own, one below the other, where a step belongs, are both taken for steps: don't put text there.
- `{from: ...}` and CEL are looked up while the child runs, and only in the child. Hand over a value of the parent with `inputs:`.
- **A tool that there isn't stops the child before its first step**, with the names of those that there are: `prime.check: Unknown plugin: 'grepp'. Supported plugins: ...`. The `use` fails, under its own `retries` and `on_error`; an `on_error` of the step itself doesn't help.

All of this holds for a [`reflector`](#reflector)'s plan too. Its warning is about a step of the plan and one beside the reflector: ``Reflector 'prime.look': {{prime.facts.value}} names a step of the plan and one of the document around it; the plan's own counts.`` The text of a `path:` or `ref:` child is not rendered by the parent.

**Output namespacing modes:**

| Mode | Trigger | Behavior |
|------|---------|----------|
| Declared-outputs | `outputs:` is set, OR child orchestration declares an `interface:` with `outputs` | `prime.<use_name>.value` is a flat dict of declared keys mapped to dot-path values from the child state |
| Full-namespace | No `outputs:` set, no interface outputs | The entire child `prime` subtree is exposed at `prime.<use_name>.<child_effect>.value` (matches `dynamic` namespacing) |

**Recorded pins (`runtime.library_refs`):**

Every `ref:` that resolves through a library source is recorded in the run state under `runtime.library_refs`, and mirrored onto the effect's own `meta.library_ref`:

```json
{
  "ref": "hub:utilities/critique",
  "source": "hub",
  "path": "/home/me/.cache/circuitry/library/hub/6f1c…/utilities/critique.yml",
  "sha": "6f1c9a2…",
  "cache_path": "/home/me/.cache/circuitry/library/hub/6f1c9a2…",
  "resolved_at": "2026-01-30T12:00:00+00:00"
}
```

For a `github` source, `sha` is the commit that the cache was at and `cache_path` is the directory it was served from. Local sources (`curation`, `folder`) have no commit, so `sha` and `cache_path` are `null` and the resolved `path` is the record.

There is one list for the run. It has every library document that ran, once, in the order of their first use, however deep it was used: in a child's child, a loop, a branch, a generated plan or the parts of a decomposed prompt.

The list is a record, and nothing reads it to choose a commit. A `ref` always resolves to what the cache has. Only `cof library refresh` changes that, so until then every run gets the same documents, without the network.

A run that is resumed goes on with the saved list, so the documents of finished steps stay on it. If a `ref` that it uses is at another commit by now, both entries are in the list, and the run warns once: ``use 'hub:utilities/critique': it is at commit def4567 now; the run that is being resumed used abc1234.``

**A `ref` that can't be found fails early:**

`cof check` reports a `ref:` that no configured source has, and a run refuses it in its preflight, before the first step, in the words that the step itself would have:

```
library_ref:utilities/nothere: not ready — Use effect 'a': ref 'utilities/nothere' did not
resolve in any configured library source (curation). Run `cof list` to see available entries.
```

So does a `ref:` pointing at a source whose cache has never been populated, with the command that fixes it:

```
library_ref:hub:utilities/critique: not ready — use ref 'hub:utilities/critique' cannot be
resolved: Library source 'hub' (owner/name@main) has not been fetched yet — run
`cof library refresh hub`. Run `cof library refresh hub` before this orchestration runs.
```

The check follows the static `use` graph, so a ref in a document that this one uses, by `path` or `ref`, is caught just as early. It asks the sources that the run would ask, those that your document sets itself (`runtime.library.sources`) included, and downloads nothing. `cof run --skip-preflight` and `cof check --skip-preflight` skip it.

- **An `on_error` that absorbs the failure** makes a `ref:` that no source has a warning: the effect's own (`skip` or `continue`), that of a `dynamic` or `loop` around it, or that of the `use` that leads to its document. A source that was never fetched is refused all the same.
- **Left to the run** are a name with a Mustache tag in it, and what the text of an `inline:` child names, by `ref` or by `path`.
- **Not looked up** is a `use` that the run doesn't take: one that a profile switches off (`enabled: false`), or that a run with `--from` reuses. A run with `--resume` looks up all of them, those of finished steps too.

A document that an earlier step of the same run writes into a library isn't there yet when the check looks. Name it by `path`, which a run looks for when the step's turn comes (`cof check` says that it isn't found until it is there), or use `cof run --skip-preflight`.

#### Inputs by reference

A string input is Mustache-rendered, so it always reaches the child as text. To hand the
child a value as it is (an array, an object, a number, a boolean) write `{from: <path>}`:

```yaml
- type: loop
  name: ladder
  each: {in: input.rungs, as: r}
  body:
    - type: use
      name: rung
      path: parts/rung.yml
      inputs:
        rung: {from: r}                              # the loop item, as an object
        methods: {from: prime.render.value.methods}  # an array
        base: "{{input.base}}"                       # a string, rendered as before
```

- The path is rooted at `input.`, `prime.` or `runtime.` (like `each.in` and `outputs.path`), or at
  a binding of an enclosing loop (`each.as`, `iter`), with dotted keys and integer list indices
  after it (`input.rungs.1.name`). Any other root is an error at `cof check` time.
- The child gets a deep copy: nothing it does can reach the parent's state.
- A path that resolves to nothing passes `null`; if the child's interface marks that input
  `required`, the `use` fails with the path in the message.
- `{from: <path>, as: json}` passes the value as compact JSON text instead (keys in their stored
  order), for a child that wants a string. A path that resolves to nothing still passes `null`.
  A value JSON can't carry fails the `use` naming the input. `json` is the only `as` value;
  `cof check` rejects any other. A bare `as: null` is the same as omitting `as` entirely.
- Only a mapping with the key `from` (optionally plus `as`) is a reference. Any other mapping is a
  literal value — except one with a string `from`, a `default` key, and no key outside `from`,
  `default` and `as`: that is refused when the document loads, naming the effect and the input,
  because a `use` input's reference is `{from: <path>}`, optionally with `as`, and takes no
  `default` — a path that resolves to nothing already passes `null`, and fails the `use` when the
  child's interface marks the input `required`.

#### Complete record (opt-in)

In declared-outputs mode only the declared values land at `prime.<name>.value`; what the
child did (its commands, answers, decisions) is visible in `--live-state` while each child
effect runs and once it finishes, then dropped when the `use` completes. Set `runtime.state.record_children: true` (in config, or in the orchestration's
own `runtime:` block) to keep it: each `use` node keeps its child's effects beside its
`value` and `meta`, in the same shape live state shows them, at every depth of `use`, and a
failed child keeps whatever it got to. The run's `--out` file then holds the whole run.

```yaml
runtime:
  state:
    record_children: true
```

The record is for reading after the run, not for wiring: downstream effects still read a
`use`'s declared outputs. It is also what lets `cof run --resume` continue inside a child
that failed, or was interrupted by Ctrl-C, SIGTERM or SIGHUP, instead of running it again
from the start. A child that was still running when the run was killed, or put aside at a
question, needs no setting for that (see [Resuming a Run](#resuming-a-run-cof-run---resume)).

Every `use` node also records, whether or not the setting is on:

| Field | Meaning |
|-------|---------|
| `meta.inputs` | What the child received: rendered strings, referenced values, literals |
| `meta.orchestration_sha256` | SHA-256 of the child's YAML text (the file's bytes, or the rendered inline YAML) — except a reflector's own generated plan, never dumped to YAML: its digest is the SHA-256 of its canonical JSON text (sorted keys, compact separators) instead |

#### Every attempt (meta.attempts)

A retried `use`, `tool` or `prompt` used to show only the attempt that decided the outcome:
the earlier ones' proposals, errors, `expect` results and token spend were gone the moment
the next attempt started, visible only in `--events` or an adapter's own log. `meta.attempts`
keeps every attempt that ran, oldest first. Every entry starts with the same four keys,
whatever the effect type:

| Key | Value |
|-----|-------|
| `created_at` | When this attempt started |
| `completed_at` | When it ended |
| `value` | What this attempt produced: a `use`'s declared-outputs dict (`null` in full-namespace mode or when the child failed), a tool's own `value`, or a prompt's decoded reply (`null` on failure) |
| `error` | `null` if this attempt succeeded, otherwise the text `meta.error` would show for it |

Then each effect type's own extra keys, in this order:

- **`use`:** `child_errors` (this attempt's own `meta.child_errors`), `expect` (this attempt's
  own `meta.expect`, or `null` when the check didn't run), and, only with
  `runtime.state.record_children`, `children` — this attempt's own child effects, in the same
  shape the complete record keeps under the node.
- **`tool`:** `expect` (this attempt's own `meta.expect`, or `null` when the check didn't run),
  then `exit_code` and `status_code`, each only for a provider that sets it on the node at all
  (every tool sets `exit_code`: the code its process exited with, also when that failed the
  attempt, and `null` for a non-process plugin or an attempt that ended without an exit code,
  such as a timeout; only the HTTP-family providers ever set `status_code`).
- **`prompt`:** `fallback_attempts` — that attempt's own provider tries (the
  `provider`/`provider_fallbacks` chain tried within this one attempt), each entry carrying its
  own `error_code`/`http_status` the same way the top-level field does — then `tokens_sent` and
  `tokens_received`. A prompt has no `expect` of its own (unlike a `tool` or `use` effect), so
  its entry skips straight from `error` to `fallback_attempts`.

- **Present exactly when `meta.retries_used` is** — one attempt (a dry run, a failure before
  the first attempt) never gets an `attempts` list at all, not an empty one.
- **The last entry is the deciding attempt.** Its own fields equal the node's own top-level
  ones (`value`, `error`, a `use`'s `expect`/`child_errors`, a tool's `expect`, a prompt's
  `fallback_attempts`/`tokens_sent`/`tokens_received`); `meta.created_at`/`meta.completed_at`
  tie to its first/last entry. The token counts of a prompt that failed are the exception:
  the entry has those of the attempt's last call, like every other entry, and the node's own
  `tokens_sent`/`tokens_received` are `null`, because no reply was accepted.
- **A `use`'s own retry starts from a clean node.** From the second attempt on, the previous
  attempt's child effects are removed from under the node — kept in its own `attempts` entry
  when `record_children` is on — so the final node never mixes an earlier attempt's step (an
  `if` branch it alone took) with the deciding one's, in either `record_children` or
  full-namespace mode. What an earlier pass of a loop without a name left there goes, too,
  right before the child runs. A `tool` or `prompt` effect is a leaf and has no child effects to clean
  up this way.
- **Written as soon as an attempt ends**, before the backoff wait — so `--live-state`, and (for
  a `use`) the effect's own `expect` and `inputs`, can read the attempts before the current
  one:
  ```yaml
  inputs:
    earlier: {from: prime.theme.meta.attempts}  # null on the first attempt
  ```
- After `on_error: skip`/`continue` absorbs an exhausted retry, the entries are a record of what
  each attempt produced — downstream still reads the node's own `value`, which is `null`.
- Reset at the start of every pass, same as `expect` and `retries_used` — a reused node (an
  unnamed loop's next pass, `--state` carryover) never shows an earlier pass's attempts.
- **Also reaches run totals, summed over every attempt.** A prompt's own
  `meta.tokens_sent_total`/`tokens_received_total` already sum every attempt's spend, retried
  or not — the entries just make that spend readable per attempt, they don't add to it. A
  tool's or `use`'s `expect: {mode: model}` check spends its own tokens on every attempt,
  including one that is later retried, and those reach `last_run.totals` on both engines too,
  summed the same way: every attempt that ran a check, not just the deciding one. Each
  attempt's own `expect.tokens_sent`/`tokens_received` is readable inside that attempt's own
  `meta.attempts` entry; the deciding attempt's is also on the node's own `meta.expect`. A
  parent `dynamic`'s own token sum (`core/dynamic.py`'s `_sum_tokens`) walks the same attempts,
  so it counts a retried attempt's `expect` spend too, not just the deciding one's.
- **No size cap.** A prompt's own entry repeats that attempt's whole decoded reply in `value`
  (and, inside `fallback_attempts`, a losing attempt's `raw_reply`, already capped the way the
  top-level field is) — a document sending many large prompts through a few retries keeps every
  reply in state. [`runtime.state.prompt_sent`](#recording-the-prompt-text-runtimestateprompt_sent)
  shapes only `meta.prompt_sent` itself (the text sent, set once per pass before the retry loop);
  it has no effect on `meta.attempts`, whose entries never carry the prompt text at all, only
  what came back.

**Cycle detection:**

The runtime tracks a per-execution call stack of resolved orchestration paths. If A invokes B which invokes A, a `RecursionError` is raised before infinite recursion happens. The same check runs statically during `validate()` — cycles are detected at validate time before any execution. The static walk follows `ref:` edges **across sources**, resolving remote entries to their cache paths, so a cycle that closes through a `github` source (A in a folder → B in the hub cache → A) is caught statically too. Inline-mode subs are excluded from the static check (their content renders at runtime) but the runtime hashes the rendered YAML, so an inline template producing identical YAML in a parent of itself will still be caught.

**Example — library reference, declared outputs:**
```yaml
- type: use
  name: critique_step
  ref: utilities/critique
  inputs:
    content: "{{prime.draft.value}}"
    criteria: "clarity, accuracy, brevity"
  outputs:
    score: {path: prime.score.value, type: number}
    notes: {path: prime.notes.value, type: string}
```

**Example — source-qualified library reference:**
```yaml
- type: use
  name: hub_critique
  ref: hub:utilities/critique   # exactly the source named 'hub'; never another
  inputs:
    content: "{{prime.draft.value}}"
    criteria: "clarity, accuracy"
```

**Example — filesystem path, full-namespace mode:**
```yaml
- type: use
  name: research
  path: ./local/research-helper.yml
  inputs:
    topic: "{{prime.intake.value}}"
# child has effects 'gather' and 'synthesize';
# both are reachable as prime.research.gather.value and prime.research.synthesize.value
```

**Example — inline, LLM-generated plan:**
```yaml
- type: prompt
  name: plan
  template: "Output a Circuitry orchestration YAML to ..."
- type: use
  name: run_plan
  inline: "{{prime.plan.value}}"
  validate: true
```

### Generated documents and tools

A document produced while a run executes — a reflector's plan, a `use`
whose `inline:` is rendered from state, or a decomposition plan — is held
to limits an author-written document isn't:

1. **It can never widen the shell allowlist.** A generated `shell` tool
   effect's own `params.allowed_commands` may only narrow the effective
   allowlist — the union of the host config's default/pinned commands and
   every literal `shell` effect's own `allowed_commands` in the document
   that generated it; an entry outside that union is refused by name. A
   generated `service` tool effect's `params.shell` is decided the same
   way the `service` plugin itself decides it, and a true value is
   refused outright. A `service` effect that starts a process without
   `shell: true` has its executable (the first element of its argv list)
   checked against the same allowlist, as a bare name — a path never
   counts as a member of it — and its `env` may not set `PATH` or any
   `LD_*`/`DYLD_*` key. The decomposition planner runs as its own literal
   document, so decomposition works inside a generated document; the plan
   it produces runs with these limits.
2. **It gets a tool allowance.** It may use only the tool providers the
   document that generated it uses itself, statically — every `type: tool`
   effect anywhere in that document's own text, including inside a literal
   `use: inline:` child, and `systemone` for a `mode: decision` condition — plus whatever the generating `use`/`reflector`
   effect's own literal `allow_tools:` adds. `allow_tools` must be a literal
   list of plain strings naming known providers; a Mustache template, a
   `{from: ...}` reference, or an unknown name is a `cof check` error.
   The `kind` of a `sql` step counts as a part of the tool's name: a document
   with `kind: sqlite` lets its plan use SQLite, and no other database. Where the
   document leaves the kind to the run (a template, `{from: ...}`, `params_json`),
   and with `allow_tools: [sql]`, it is every kind. `postgres`, the old name, is the
   same as `sql` with `kind: postgres`.
   `ask` differs from all other tools: a generated document may ask a person
   only with `allow_tools: [ask]`, also where the document that generated it
   asks something itself.
3. **The allowance is inherited.** Every document nested inside an already
   generated one is generated too, whatever its own `inline:` looks like —
   including a `use: {path: ...}`/`ref:`/`orchestration:` child, which no
   longer gets a fresh ceiling of its own just because it names a separate
   file — and is judged against the *same* ceiling its enclosing document
   was, never recomputed from the generated document's own text. A nested
   `use`/`reflector` effect's own `allow_tools:` is itself part of that
   generated text, so it can never grant anything beyond what the
   enclosing document was itself allowed.
4. **The refusal happens twice.** Statically, when the generated document
   is compiled, before any of its effects run — naming the generated
   effect, the tool provider or command, and (where one exists) the fix.
   And again, authoritatively, right before each tool effect inside it
   actually dispatches, on every retry, against its final provider and
   params (after Mustache rendering and the `params_json` merge) — this is
   the only check that can see a value `params_json` set or a `{from: ...}`
   reference that only resolved to a disallowed value once rendered; a
   refusal there fails that one attempt and is never retried. Either way
   the failure belongs to the generating `use`/`reflector` effect, so its
   own `on_error` applies like any other failure.

Telling a generated document from an author's own: an author-written
`inline:` whose *structure* is literal, with only scalar values templated
in, is unaffected and keeps working exactly as before. That needs the
unrendered template to parse as YAML on its own, so quote a tag that stands
for a value (`seconds: "{{seconds}}"`): an unquoted `{{seconds}}` is a YAML
flow mapping, the template then doesn't parse before rendering, and the whole
child counts as generated. When the value has to stay a number, name the tools
the child needs in the `use` effect's `allow_tools:` instead. A reflector's plan
has no author template to compare against at all, and is always generated.
A value is still generated, even in an otherwise-literal structure, at a
security-sensitive field (`type`, `provider`, `allow_tools`,
`allowed_commands`, `shell`, `inline`, `path`, `ref`, `orchestration`, and a
condition's `mode` that renders to `decision`) that
only matches the rendered document's value by coincidence rather than
appearing in the unrendered text verbatim — a Mustache tag that renders to
`shell` today can render to anything else tomorrow, a tag there that waits
for a step of the child counts too, and a nested
`inline:`/`path:`/`ref:`/`orchestration:` that only matches by rendered
value is never the author's own either.

A decomposition plan (`runtime.complexity.decomposition`) follows rule 1
(it is always generated too) and rule 3's inheritance: it runs with the
enclosing context's own limits when it already has any, or otherwise the
document it serves uses itself, statically, plus a fixed set of
side-effect-free data tools it is always additionally allowed, since it
has no `use`/`reflector` effect of its own to carry an `allow_tools:` and
the merge step it commonly adds (a `tool` effect combining chunk results)
needs one of them when the document it serves uses no tool at all:
`json`, `regex`, `math`, `cel`, `clock`, `base64`, `hex`, `uuid`,
`validate_yaml`. `csv` and `hash` are deliberately not in that set: both
support reading an arbitrary local file by path (`from_path`). It never asks a
person, whatever the document around it may do.

See [the threat model](./threat-model.md#11-generated-documents) for the
full rule and why it exists.

---

### `yield`

Renders `template` and stores the text — a prompt as a *value*, with no model call and no token count. Works in every flow and container (`if`, loops, dynamics, `use` children) and with `--resume`, exactly like any other leaf effect. A render failure goes through `on_error`, like any other effect's failure.

**State output path:** `prime.<name>.value`

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"yield"` | yes | — | |
| `name` | string | yes | — | Pattern `^[A-Za-z_][A-Za-z0-9_]*$`; `iter_<N>` reserved; `value`/`meta`/`input`/`prime`/`runtime` reserved |
| `template` | string or `{file: <path>}` | yes | — | Mustache template; see [Prompt composition](#prompt-composition) for `{{> name}}` and `{file: ...}`. `{{x}}` does not HTML-escape (prompt text, like a prompt's own `template`) |
| `inputs` | object | no | — | Prompt-local key/value pairs for template rendering, same as a `prompt` effect's |
| `description` | string | no | — | Human-readable description |
| `on_error` | string | no | `fail` | `fail`, `skip`, `continue` |
| `label` | string | no | — | Mustache template rendered when this yield starts, against the same context `template` renders against — see [Labelling an effect](#labelling-an-effect) |

Model-only keys — `prompt_type`, `schema`, `model`, `provider`, `provider_fallbacks`, `params`, `retries`, `timeout_ms`, `deterministic`, `assets`, `group`, `messages` — are not accepted: a `yield` effect never calls a model.

**Example — building a value other effects reference:**
```yaml
- type: yield
  name: brief
  template: |
    Audience: {{input.audience}}
    Tone: professional, concise.
- type: prompt
  name: draft
  template: |
    {{> brief}}
    Write a paragraph about {{input.topic}}.
```

---

### `report`

Tells watchers (`--events`, `osi`, `cof run`'s own console) what the run is doing: renders `message` and publishes it, with optional `data` selected from the shadow state. A report never fails the run — it has no retries, no `on_error`, no capability check, and a missing/`null` `{from:}` path in `data` becomes `null` with a warning rather than an error. It is never counted as work: it does not fire the start/end hooks a tool/prompt/yield/... fire, so it never shows up in `--events` as a `start`/`end` pair and never counts toward `runtime.last_run.totals.effects_run` or a watcher's own effect counts — even disabled by a profile: a disabled named report still writes the usual skip node, but still fires no start/end pair either, so it still doesn't count. It can go anywhere any other effect can: the top level, `dynamic`, `if` branches, loop bodies (chain and tree), `use` children and `finally`.

**State output path:** `prime.<name>.value` — only when named. An unnamed report writes no state node at all; its `--events` line (below) still carries everything it published.

| Field | Type | Required | Default | Constraints |
|-------|------|----------|---------|-------------|
| `type` | `"report"` | yes | — | |
| `name` | string | no | — | Pattern `^[A-Za-z_][A-Za-z0-9_]*$`; `iter_<N>` reserved; `value`/`meta`/`input`/`prime`/`runtime` reserved. When set, the report also writes `prime.<name>.value = {message, level, data}` with the usual `meta.created_at`/`completed_at` |
| `message` | string | yes | — | Mustache template, rendered like a prompt template — the shadow state plus the bindings of any enclosing loop — in the same scope a prompt's own `template` sees. `{{x}}` does not HTML-escape (prompt text, like a prompt's own `template`); a missing key renders empty, same as any other template |
| `data` | object | no | — | Values attached to the report. A leaf anywhere in `data` (any depth, objects and lists) may be `{from: <path>}`, resolved in the same scope as [Params by reference](#params-by-reference) — but narrower: no `default:`, no `as:`, since a report never fails on an unresolved path. A leaf that is a string is Mustache-rendered the same way `message` is; anything else is kept as written |
| `level` | `"info"` or `"warning"` | no | `info` | How watchers show the report — `cof run` styles a `warning` report the way it styles its own warnings |
| `description` | string | no | — | Human-readable description |

Model-only/retry-shaped keys — `on_error`, `retries`, `timeout_ms`, `expect`, and the like — are not accepted: a report never calls a model and is never retried.

A `{from: <path>}` leaf in `data` that doesn't resolve — a missing path, or one that resolves to an explicit `null` — becomes `null`, with a warning naming the report and the path (`report at '<path>' data '<field>': '{from: <path>}' did not resolve to a value; using null.`). `cof check` validates `message`'s Mustache syntax and roots every `{from:}` leaf in `data` the same way a tool effect's `params` are rooted. If rendering raises anyway (a genuine template failure, not a missing path), it is logged as one warning and the report still publishes, with an empty message and no data — a report must never fail the run.

**`--events`.** Each time a report runs, the stream gets one `report` line: `{"v":1,"seq":…,"ts":…,"ev":"report","path":…,"level":…,"message":…,"data":…}`. `path` is the report's own state path when it is named; otherwise it is the path of the container it runs in (`prime` at the top level, `prime.<loop>.iter_N` in a pass, a dynamic's own path inside it, and so on) — the same fallback `dispatch`'s own path uses for an unnamed container. `data` is omitted when the report has none; when its compact JSON exceeds 16 KiB, it is replaced by `"data_truncated": <size in bytes>` instead — a named report still keeps the full value in the shadow state regardless. See "Watching a Run" below and `electricity/docs/spec/runtime-semantics.md` §8.7 for the full line format.

**Console.** `cof run` prints the report's own line only on an interactive terminal: never under `--quiet`/`--json`/`--tail`, and never when stdout is piped or redirected. `electricity` has no such flags, so it prints the line only when stdout is a TTY.

**Recorders.** Every recorder that implements the optional `on_report` hook receives one call per report: `report`, a dict with the same fields as the `--events` line minus the envelope (`v`/`seq`/`ev`) — `ts`, `path`, `level`, `message`, then `data` or `data_truncated`. A recorder without the hook hears of no report, and one that raises is logged and never fails the run. Reports reach recorders whether or not `--events` is set. [Recorders](recorders.md#what-becomes-of-a-report) says which of them write a report down, and how.

**`cof tui`.** The Run view's log shows each report as `▸ <message>`, a `level: warning` one in the theme's warning colour — the message's first line only, capped at 120 characters. Its status line tracks the latest report alongside whatever it already shows.

**Resume and dry run.** On `--resume`, a named report that already completed is skipped like any completed effect; an unnamed one runs again when reached. `--dry-run` renders and publishes reports normally — unlike most effects, there is nothing a dry run would skip, since a report never does anything besides render and publish.

**Example — narrating a loop's progress, with a value other effects never see:**
```yaml
- type: loop
  name: slices
  each: {in: prime.plan.value.slices, as: slice}
  body:
    - type: report
      message: "Implementing {{slice.title}}"
      data:
        files: {from: slice.files}
    - type: tool
      name: implement
      provider: agent
      params: {prompt: "…"}

- type: report
  name: review_summary
  level: warning
  message: "Review found {{prime.review.value.serious}} serious issue(s)"
  data:
    findings: {from: prime.review.value.findings}
```

---

## Prompt Composition

A prompt is often built from reusable pieces: a house style, a set of rules, a brief another effect produced. Three features compose them, without a model call for the ones that don't need one.

### Declared prompts (`prompts:`)

A top-level `prompts:` map declares named text, as a string or `{file: <path>}` (below):

```yaml
prompts:
  voice: |
    Plain, direct sentences. No marketing language.
  rules:
    file: prompts/rules.md

effects:
  - type: prompt
    name: draft
    template: |
      {{> voice}}
      Summarize {{input.topic}} in five lines.
      {{> rules}}
```

A declared prompt's own text is a template, rendered — recursively, so one declared prompt may include another — against the same context as wherever it is spliced in. Its own `{{x}}` tags never HTML-escape, wherever it is included (see the no-escape rule under [Mustache Template Interpolation](#mustache-template-interpolation)).

### `{{> name}}`

`{{> name}}` splices text into a template. It works in every prompt template and messages entry, every `yield` template, every declared prompt, every prompt file, a tool's `params`/`prompt`/`params_json`, and a `use` effect's `inputs`/`inline` — and it can appear any number of times, so several pieces can be concatenated in one string (`prompt: "{{> look}}, {{> shot}}"`). `name` is either:

- **A declared prompt** (above).
- **A `yield` effect, or a `prompt` effect whose reply is text** (`prompt_type` unset or `text`). The text it produced is inserted verbatim and never rendered again, so a model's reply containing literal `{{...}}` cannot inject a tag — it inserts exactly what `{{{prime.<name>.value}}}` would insert at that point. A dotted name (`{{> pipeline.outline}}`) is the effect at `prime.pipeline.outline` — the same reach a bare `{{prime.pipeline.outline.value}}` already has into a nested/composed effect's own state. An effect that was skipped, or that failed under `on_error: continue`, renders as an empty string, as `{{{prime.<name>.value}}}` does.

The inserted text drops one final line break (`\n` or `\r\n`): `{{> voice}}` alone on its own line does not add a blank line, and `the {{> tone}} tone` stays one sentence. Nothing else about surrounding whitespace changes — no Mustache standalone-partial re-indentation.

`cof check` rejects: an unknown name; a name that is both declared and an effect; an effect that is neither a `yield` nor a text `prompt`; a cycle among declared prompts. A template that reaches a run anyway (a generated reflector/decompose plan, a `use: inline` child) fails the same way, under the effect's `on_error`. In an `inline:` child a `{{> name}}` can also name a step of that child. A child document run with `use` sees only its own declared `prompts:` — never the parent's.

`cof check` also warns — it still compiles and runs — when a `{{> name}}` names an effect that cannot be guaranteed to have run yet: a sibling inside the same `flow: tree` dynamic or `reflector` (or the document's own top-level `flow: tree`), or anything nested under one of that container's children, including inside a loop's body. (A tag with the path itself gets [a warning too](#state-path-addressing).) Tree children dispatch with no fixed order, so the reference renders `""` whenever the named effect has not finished yet; the warning names the reference, the effect it names and the `flow: tree` container it shares one with. No warning for `flow: chain` (the default), where order is defined — including a `flow: tree` dynamic/`reflector` that has already finished entirely before an enclosing `flow: chain` sibling starts; only a container both the reference and the named effect sit inside, at the point their paths diverge, matters. A loop's own `flow` is never the cause: its body runs its steps in order within one pass regardless, whatever the loop's own flow is — only an *enclosing* `flow: tree` container can make a reference inside a loop's body unsafe. A bare `{{> name}}` is resolved exactly the way an unknown-name check already resolves it (see [Bare sibling references everywhere](#bare-sibling-references-everywhere-not-just-inside-a-loopif)): a named `dynamic`'s or `reflector`'s own children are never bare-visible, even to each other — only the dotted form (`{{> dynamic_name.child}}`) reaches them. A reference reached only through a declared prompt is still checked, against the position of the effect whose own template included it (not the declared prompt's own text, which has none of its own).

Everywhere else a template renders — an `if`/`while` model template, a decision-mode condition's `question`, `state` and `criteria`, `expect.template`, an asset's `ref` — `{{> name}}` is still unconditionally an error (see the last bullet under [Mustache Template Interpolation](#mustache-template-interpolation)).

### Prompt files (`{file: <path>}`)

`{file: <path>}` can replace the text of a declared prompt, a `prompt` effect's `template`, a message's `content`, or a `yield`'s `template`. The file's text is used exactly as inline text would be — as a template, rendered with the same context.

- `<path>` is a literal relative path (no `{{ }}`), resolved against the directory of the document that names it.
- After symlinks are resolved, it must stay inside the document's project: the directory of the nearest `circuitry.config.json`/`config.json` at or above the document, or the document's own directory when there is none. `../prompts/x.md` is fine as long as it stays inside. Absolute paths and paths that leave the project are errors.
- A library document (`use: ref:`, `cof run-library`) resolves against its own file in the library source, against the same project rule above applied to the child's own location — except a `github` source, which has no project config of its own to discover: it is confined to the cached tree at the pinned commit instead, never anywhere else on disk.
- Files are read when the document is loaded and compiled, never mid-run. `cof check` reports, naming the field, a file that is missing, unreadable, not UTF-8, or larger than 1 MiB.
- A document generated at run time (a reflector/decompose plan, a `use: inline` child) cannot use `file:` — that is a compile error. Neither can a document with no file of its own (stdin, an SDK string).

```yaml
prompts:
  style_guide:
    file: prompts/style.md

effects:
  - type: prompt
    name: draft
    template:
      file: prompts/draft.md
```

#### Reading a prompt file at dispatch (`file: {from: <state path>}`)

Some runs build their prompt texts at run time: a tool writes one prompt file per item, because the text is too large or too specific to template from state. Passing each text through state saves it twice (in the tool's `value` and in the prompt's `meta.prompt_sent`) and makes a text that contains `{{` (source code, another template language) survive mustache rendering. A `prompt` effect's `template`, and a message's `content`, can instead name the file in state and read it when the effect dispatches:

```yaml
- type: prompt
  name: edit
  template:
    file: {from: prime.prep.value.prompt_file}
    within: {from: input.work_dir}
```

This form is for a `prompt` effect's `template` and `messages[].content`, and the `agent` tool's `params.prompt` (below): not a `yield`, and not the top-level `prompts:` map (both are compile errors).

- **When it is read.** The state path's value is a file path. The file is read when the effect dispatches, not when the document loads, once per execution of the effect and before its first attempt; retries and `provider_fallbacks` reuse that text. The file's content is run data: it is not part of the document hash `--resume` checks, so changing the file after a failed run does not refuse a resume, and the resumed effect reads the new text.
- **Used verbatim.** The text is not rendered (no mustache, no `{{> name}}`), and its bytes are used as they are, newlines included. A run that wants rendering does it when it writes the file.
- **`within` is required.** It is a literal absolute path, or `{from: input.<name>}`, so it comes from the document or the run's inputs and never from the output of an effect in the same run; `cof check` rejects any other form. A relative file path resolves against it, and after symlinks are resolved the file must be inside it.
- **Trust.** The same rule as `{file: <path>}` for a limited document (a library entry, MCP, REST, a plan a model generated): a literal `within` can name only a directory inside the document's own project, and a `within` taken from `input` is held to the same rule when the effect dispatches. A document run by path can name any directory. A document generated at run time (a reflector or decompose plan, a `use: inline` child) cannot use it at all: a compile error. A `use` child named by `path:` has its parent's trust: a child of a trusted parent may name any `within`, a child of a limited parent is limited and confined to its own project. A child resolved through the library (`use: ref:`, or the deprecated `orchestration:` form when it falls back to the library) is always limited, whatever its parent is. A child named by path is part of the code its caller runs and trusts, the same as running it by path; a library child is someone else's document. In a `use` child, `input.<name>` is whatever the parent maps to it, which can be another effect's output, so the parent's author decides what a trusted child may read. A `use: path:` that points into a library cache inherits its parent's trust, unlike a root document at a cache path (which is limited): name library documents with `ref:` to get them limited.
- **Errors.** Each fails the effect, so `on_error` applies, with a message naming the effect, the field (`template` or `messages[<i>].content`) and the path: no such file; not a regular file; outside `within`; unreadable; not UTF-8; larger than 1 MiB (1,048,576 bytes, the same cap as `{file: <path>}`); the state value is not a string (a missing path included).
- **Record.** `meta.template_files` lists one `{field, path, sha256, chars}` per file read — `path` the resolved path, `sha256` the hex SHA-256 of the file's bytes, `chars` the text's length in Unicode code points. A messages prompt can read several, so this is a list; the key is absent when the prompt read no file.

With [`runtime.state.prompt_sent: sha256`](#recording-the-prompt-text-runtimestateprompt_sent), a prompt built in a file leaves no copy of its text in state.

**The `agent` tool's `prompt`.** A `tool` effect with `provider: agent` takes the same form, by the same rules, for its task: `params.prompt: {file: {from: <state path>}, within: <dir>}`. The file is read once, before the first attempt, and a retry and the session's repair turn use that same text; the errors name the effect, `params.prompt` and the path. `meta.template_files` holds one `{field: "params.prompt", path, sha256, chars}` entry, and `meta.params_rendered.prompt` keeps the `{file, within}` form with the resolved paths, never the text. `params_json` cannot supply the form (its `within` would come from state), and with `params.prompt` in the form it must not set `prompt` at all; it may set the agent's other params. `cof check` rejects both when the raw `params_json` shows them, and the effect fails at dispatch otherwise. A string `prompt` is unchanged. See [`docs/plugins/agent.md`](./plugins/agent.md#a-prompt-from-a-file).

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

**The `agent` tool's live progress.** While the session's CLI is running,
its node gains `meta.live`: a summary (numbers, times, ids, the model
name and tool names only — never prompt/reply/thinking text, tool
arguments, tool output, file contents or the environment), published
through `Store.set` the same way `meta.waiting_for` is, so it reaches
`--live-state` at most once a second with no new event type. It is
removed once the attempt ends, success or failure, except when the run
itself is interrupted, when it is left as the only record of that
attempt's session id and transcript. A retried attempt gets a fresh one,
carrying `earlier_attempts: {tokens_sent, tokens_received}` from before
it; the repair turn continues the same one. The compact transcript
(`meta.raw.transcript`) is JSONL, written as the session goes rather than
only after each turn, and `meta.raw` gains `context_tokens`,
`context_window`, `tool_counts`, `turn_tokens`, `turn_started_at`,
`turn_cached_tokens`, `files_changed`, `lines_added` and `lines_removed`
once the attempt ends. `turn_started_at` (when each turn started, ISO 8601
UTC) and `turn_cached_tokens` (how much of its input was read from cache)
have one entry per entry of `turn_tokens`, in both `meta.live` and
`meta.raw`, and are absent when the CLI doesn't report them for every one
of those turns. `model`, in both
`meta.live` and `meta.raw`, is the effect's own `model` param or, when it
sets none, the model the CLI reports. See
[`docs/plugins/agent.md`](./plugins/agent.md#live-progress-while-the-session-runs).

#### A running subprocess tool's live output

While `shell`, every plugin built on the shared subprocess helper
(`awk`, `gh`, `imagemagick`, and the rest), or `ffmpeg` is still running
— not every plugin that runs a program (`gpg`, `pdf_render`,
`diff_patch` and `comfyui` don't publish this); not the `agent` tool,
which has its own `meta.live` above; not `http`, which has no process —
its node carries:

```json
{"v": 1, "started_at": "...", "updated_at": "...",
 "stdout_tail": "...", "stderr_tail": "...", "stdout_bytes": 0, "stderr_bytes": 0}
```

`stdout_tail`/`stderr_tail` are each the last 20 lines read so far on
that stream — the current line counts as the last one of them and shows
as soon as it has been read, even before a newline ends it — cut, by
dropping whole lines from the front (never a fragment of one), to stay
within 4 KiB of UTF-8; a single line longer than that is itself cut to
its own last 4 KiB first. Decoded separately from, and more loosely
than, the final `meta.stdout`/`meta.stderr` decode, which this feature
never touches: invalid bytes are replaced (U+FFFD) rather than failing
the tail. `stdout_bytes`/`stderr_bytes` are the raw bytes read on each
stream so far, before that decode — not just the tail, and not the
decoded text's own length. Each tail goes through the same secret
scrubbing as the rest of the node, plus, for a secret whose resolved
value spans more than one line, dropping any tail line that still
carries a whole line of it (the tail's own bound can otherwise keep part
of a multi-line secret without ever matching it whole). Published
through `Store.set` at most once a second, the same way the `agent`
tool's own `meta.live` is, plus one more publish once output stops for a
second; removed before the node's final write, so a finished node is
byte-identical to one without this feature. `--events` gains nothing
from it.

---

## Concurrency Limits

`runtime.max_concurrency` and `runtime.concurrency_groups` cap how many
`tool`/`prompt` effects dispatch at once **across the whole run** — not just
within one `flow: tree` loop or parallel `dynamic`'s own fan-out
(`max_concurrency` on a `loop`/`dynamic` effect, see those sections, is still
a separate, per-container bound; the stricter of the two always wins for an
effect both apply to).

```yaml
runtime:
  max_concurrency: 4          # at most 4 tool/prompt effects run at once, anywhere in the run
  concurrency_groups:
    gpu: 1                    # at most 1 effect with group: gpu runs at once, anywhere in the run
    comfy: 2
```

- **`runtime.max_concurrency`** is a single run-wide cap shared by every leaf
  effect dispatched anywhere in the tree — every tree loop's iterations, every
  parallel `dynamic`'s branches, and every `use` child's own effects, all draw
  from the same pool of slots.
- **`runtime.concurrency_groups`** names additional, independent caps. A
  `tool`/`prompt` effect joins one with its own `group: <name>` field; it then
  waits for a free slot in that group *and* in the run-wide cap (if one is
  set) before dispatching. An effect with no `group:` only ever competes for
  the run-wide cap.
- **Only leaf effects — `tool` and `prompt` — ever hold a slot.** A container
  (`dynamic`, `loop`, `use`, `if`, `reflector`) never dispatches itself, so it
  never counts against either cap and never holds one while its own children
  are still running — the thing that makes nesting safe: a container can
  never block on a slot one of its own children needs. `group:` is only valid
  on `tool`/`prompt`; `cof check` rejects it anywhere else, and rejects a
  `group:` name `runtime.concurrency_groups` doesn't define.
- A slot is acquired immediately before dispatch and released immediately
  after; for a `prompt` effect, one dispatch (its whole retry chain, `retries:`
  included) holds the slot the whole time — a retried attempt is the same
  logical dispatch, not a fresh one competing for a fresh slot.
- **Waiting is visible.** An effect blocked on a slot shows
  `meta.waiting_for: <"global"|group name>` on its own node — in `--live-state`
  while it waits, and in the verbose CLI display — cleared back to `null` the
  moment it's granted one.
- Set either in `config.json` or in the document's own `runtime:` block
  (merged key by key over config, same as any other `runtime:` setting); an
  untrusted document (reached via a `use ref:`, a library name, MCP, or the
  REST trigger, rather than run by path) cannot set either — the same rule
  every `runtime:` key besides `complexity`/`limits`/`state` already follows, see
  [File Structure](#file-structure). This keeps a shared, host-protected
  resource (a single GPU, a rate-limited third-party API) out of reach of a
  document the host did not choose to trust.

**Example — one GPU-bound tool shared across parallel branches:**
```yaml
runtime:
  concurrency_groups:
    gpu: 1

effects:
  - type: loop
    name: render_frames
    flow: tree
    each: {in: input.frames, as: frame}
    body:
      - type: tool
        name: upscale
        provider: comfyui
        group: gpu
        prompt: "the same scene, sharper"
        params: {reference_image: "{{{frame}}}", denoise: 0.2}
```
Every iteration of `render_frames` still runs in parallel; only the
`upscale` tool call inside each one waits its turn for the single `gpu`
slot, so two upscales never run against the same GPU at once no matter how
many frames are in flight.

---

## Limits for a Whole Run

`runtime.limits` stops a run that takes too long, uses too many tokens or
costs too much:

```yaml
runtime:
  limits: {time: 30m, tokens: 200000, cost_usd: 2}
```

| Key | Option | Value |
|---|---|---|
| `time` | `--max-time` | How long the run may work: a duration with its unit, as `90s`, `30m`, `2h` or `1h30m` |
| `tokens` | `--max-tokens` | How many tokens its models may use, sent and received together: a whole number above 0 |
| `cost_usd` | `--max-cost` | What it may cost, in US dollars: a number above 0 |

Each can stand in config.json, in the document, and as an option of `cof run`,
`cof run-library` and `electricity run`. **For each of the three, the smallest
counts.** So a document can only lower what you allow, and every document may
set limits, also one from a library. The limits in config.json hold for every
run: also for one that the MCP server, the REST trigger, a schedule or `cof tui`
starts. `runtime.effective_settings` has the limits that count, and its
`sources` say where each came from. The settings of a document that another one
[uses](#use) count nowhere, and its limits don't either.

**When a limit is reached,** the run stops as after a first Ctrl-C (see
[Resuming a Run](#resuming-a-run-cof-run---resume)): the programs that run are
ended, no other step, branch, pass or attempt begins, `finally:` runs, and the
state is written. No `on_error` and no `retries` takes this for a failure. The
error says which limit it was, where it was set, and how far the run had come:

```
The run reached its limit: 200,000 tokens (runtime.limits of the config); it had used 203,512. 41 steps had run. Go on with --resume and a higher limit.
```

The exit code is `124`, as with the program `timeout`, and
[`run_end`](#watching-a-run-cof-run---events) has `"limit": "tokens"`. A signal
that comes after that still counts: the run then ends with the signal's own
error and exit code, and a second signal ends it at once.

**`--resume`** goes on from there. Give it a higher limit, because the run
counts its own work only, and not what it takes from the earlier one. (The same
limit gives it as much again.) A limit in the document has to be raised in the
document. That makes it a changed one, so add `--force`.

**What counts** is what `runtime.last_run.totals` counts, also in the documents
that a document uses, in the plans of a reflector and in the parts of a prompt
that is split:

- **Tokens and cost are known when a step ends.** What is being written at that
  moment by other steps comes on top, so a run can use more than its limit. The
  attempts of a step that is tried again count together, once the step has
  ended. The questions that a [`while`](#loop) asks a model or a decision model
  count when its loop ends.
- **The cost is known only if the adapter reports one.** `perplexity`, `pi` and
  `claude_code` do, and so does the [`agent` tool](./plugins/agent.md). All
  other adapters report none, and neither does the question of an `if` or a
  `while`. Of a prompt that is tried again, only the attempt that decided counts.
  If a run has a limit on its cost and a step uses a model without a known cost,
  a warning names the first such step. Use `tokens` for those.
- **An `if` or a `while` without a `name`** has no place in the state where its
  tokens could stand. No limit sees them.
- **Time** begins where `wall_time_s` does. While an [`ask`](#ask-a-question-to-a-person)
  step waits for a person and nothing else works, it stands still: what `paused_s`
  counts doesn't count here. The wait for a line on stdin counts.

**What isn't limited:** the steps in a `finally:`, which run to their end; a
`--dry-run`; and a run whose work is done. If the last step takes a run past a
limit, or the step that it ends after (`--until`), the run is a success. Where a
question to a model comes right after that step (a loop's `while`, or an `if`),
the limit stops the run before it is asked.

**What can't be ended:** `cof run` and `electricity run` interrupt whatever a
step waits for, with the exceptions that a signal has as well. On Windows, and in
a run that isn't on a program's main thread (the MCP server, the REST trigger, a
schedule, `cof tui`, a program that uses the Python package), `cof` ends the
programs that a step has started, and the calls to a model that go through
`curl`. A request of the tools `http`, `rss`, `mcp` and `systemone`, the question
of an [`if`](#if) or a `while` to a decision model, or a plugin's own Python code
goes on until it has its answer or its own timeout is over. The run stops then.

---

## Outputs

`use.outputs` and `interface.outputs` declare the same thing — *expose this state path under this name* — and take the same shape. One canonical form covers both:

```yaml
outputs:
  summary: {path: prime.summarize.value, type: string}
  score:   {path: prime.rate.value, type: number, description: 0–10 quality score}
```

| Key | Required | Meaning |
|-----|----------|---------|
| `path` | **yes** | Dot-delimited state path in the orchestration that produces the value |
| `type` | no | `string`, `number`, `boolean`, `array`, `object` — declaration metadata |
| `description` | no | Prose for humans and for library listings |

**Also accepted:** a bare state-path string is shorthand for `{path: <string>}`, and works in both contexts:

```yaml
outputs:
  summary: prime.summarize.value      # identical to {path: prime.summarize.value}
```

Both spellings compile to the same `name → path` mapping and always have — the shorthand is sugar, not a second syntax. Write the object form; it is what the docs, the rules files, and the curation library use, and it is the one that has somewhere to put `type`.

### Interface

An orchestration declares its contract with a top-level `interface:` block, and it is enforced the same way everywhere the document runs: as a `use` effect's child, and at the top level — `cof run`, the SDK's `run_orchestration`, the REST trigger, MCP's `run_orchestration`, and the scheduler all share one enforcement path.

```yaml
interface:
  inputs:
    article: {type: string, required: true, description: Text to summarize.}
    style: {type: string, default: neutral, description: Tone for the summary.}
  outputs:
    summary: {path: prime.summarize.value, type: string}
```

| Key | Required | Meaning |
|-----|----------|---------|
| `type` | no | `string`, `number`, `integer`, `boolean`, `array`, `object` — checked, and used to coerce a CLI `-e` value or a `use` input rendered through Mustache (both cross as text) to the declared type. `cof check` also checks a `default:` against this — see [What `cof check` and `cof run` reject](#what-cof-check-and-cof-run-reject) |
| `required` | no | Fails the run before anything executes if this input is missing. Default `false` |
| `default` | no | Value used when the caller omits this input. Any JSON type; should match `type` when both are given |
| `description` | no | Prose for humans and for library listings |

An input `interface.inputs` doesn't declare is never rejected — undeclared extra inputs always pass through. A missing `--state` file is a hard error (`state file not found: ...`), not empty input.

An explicit `outputs:` on the `use` effect takes precedence over the child's `interface.outputs`.

On a terminal, `cof run` and `cof run-library` show the declared outputs when a run ends well, each with its name (`null` for one without a value; nothing when none has one). A document that declares none shows the value of the last effect that ran and has one, with its path in the state; an effect under `finally:` counts only when no other has a value. `--print`, `--json`, `--quiet` and `--tail` turn this off, and output that isn't a terminal never has it.

The line `Totals:` below it has the time, the number of effects that ran, the tokens, and the cost if an adapter reports one. An effect in a loop counts once for each pass, one that failed counts, and so does everything that the document of a `use` ran. The effects around others count as well: a `dynamic`, a `use`, a `reflector`, and an `if` or a `loop` that has a name. An effect that is disabled, or that `--resume` kept, didn't run. `runtime.last_run.totals.effects_run` in the state is a higher number: it also counts the documents (the run's own, and the planning and each plan of a `reflector`) and the disabled effects. `osi` and Circuitry Studio show that one.

For a program that reads the output, `--json` (which is on when the output isn't a terminal) prints one JSON object: the state when a run without `--out` ends well, and otherwise `ok`, `error`, `warnings` and `state_out`, the file that has the state, or `null` if none has it. With `--quiet` and without `--json`, a run that has an `--out` and ends well prints nothing. `--tail` into a pipe prints the last value and nothing else; only a run that failed has more to say. What `--verbose` prints goes to stderr whenever stdout is for the JSON or for `--tail`'s value, so `cof run doc.yml --verbose > out.json` shows the steps and keeps the file readable. A `Warning:` always goes to stderr. `--explain-routing` prints to stderr with `--tail`, and nothing with `--json`.

---

## Rules

`rules:` at the top level says what must always or never happen in a run, whatever a model, a person or a program answers:

```yaml
rules:
  - {step: pay, only_after: approve, when: "value == 'refund'"}
  - {step: pay, at_most: 1}
  - {step: reply, always: true}
  - {step: unlock, always_after: lock}
```

| Key | Value | Meaning |
|-----|-------|---------|
| `step` | name or path | **Required.** The step that the rule is about. A name stands for every step of that name, also under `finally:` and in the documents that this one uses; a path (`leaving.pay`, without `prime.` and without the passes of a loop) for one |
| `only_after` | name or path | It runs only after that step has ended without an error |
| `when` | CEL | With `only_after` only: a condition on `value`, which the last result of that step has to meet |
| `at_most` | whole number | It runs at most so often in a run. Each attempt of `retries` counts, or of `runtime.default_prompt_retries` in the config for a prompt without its own. What one attempt sends more than once by itself, such as to the next of the `provider_fallbacks`, doesn't. `0`: never |
| `always` | `true` | It has run whenever the run ends, also after a failure |
| `always_after` | name or path | Whenever that step has run, or has failed, this one runs after it |

Each rule has a `step` and exactly one of `only_after`, `at_most`, `always` and `always_after`.

`cof check` goes through every way that the document leaves open, and runs nothing. A rule that a run can break is an **error** with the way that leads there, and `cof run` doesn't start the document:

```
refund.yml:15: this rule can be broken: pay runs only after approve (value == 'refund')
    leaving      the model says yes
    leaving.pay  runs, and approve hasn't ended before
```

One that can't be decided before a run (a plan that a model writes, a document that is only known during the run, more than 10 seconds for all rules together) is a **warning** with the reason. A step that isn't there is an error. The rules of a document that a `use` runs are proven for that document alone. A condition about the `value` of a step, an input or what a loop goes through is followed: the same question about the same value has the same answer, and two loops over the same list have as many passes. So is what an `expect` asks about another step, and a question in a step of the tool `cel`. One that compares two of them, or asks about `meta`, can go either way; a rule that could only be broken by two such answers that may not go together is a warning, with the way, and no error. So is one that could only be broken behind a condition about what the run itself decides: `iter`, the branch of an `if`, how a loop has ended, what it has collected.

A rule is about a run that comes to its end. One that is killed has no `finally:`, and a step that was cut off begins again with `--resume`. If a rule holds only as long as nobody stops the run, `cof check` says so. [Rules](./rules.md) has the details, with examples.

electricity refuses what isn't a rule or names no step, in the same words. It doesn't prove the rules, and a run says so once.

---

## Deprecated spellings

Circuitry's parser is deliberately forgiving: every spelling below still parses and runs, and none of them will ever fail validation. They are simply not what the language teaches — one construct, one spelling, everywhere in the docs, the rules files, and the curation library.

| Deprecated | Canonical | Where |
|------------|-----------|-------|
| `type: conditional` | `type: if` | Effect type |
| `flow: chain_of_thought`, `flow: cot` | `flow: chain` | Any `flow` field |
| `flow: tree_of_thought`, `flow: tot` | `flow: tree` | Any `flow` field |
| `orchestration:` on a `use` | `ref:` or `path:` | `use` effect |

`cof validate` (and `cof check`, the TUI Validate view, and the MCP `validate_orchestration` tool) reports these as **warnings**. Warnings never change the exit code — a file full of them is still a valid file.

The same command warns when an effect is **named after an effect type** (`use`, `loop`, `if`, `dynamic`, `prompt`, `tool`, `reflector`). Name effects after the job they do — `summarize_article`, not `prompt`. Type-keyword names are generic, which is exactly why two of them end up siblings in one scope and collide.

---

## Disabling Effects

Any named effect can be switched off for a single run from a
[profile](profiles.md), without editing the orchestration:

```yaml
# profiles/no-planning.yml
effects:
  goal:
    enabled: false
```

```bash
cof run agent.yml --profile no-planning
```

A disabled effect **is not executed**. In its place the runtime writes a skip
node — deliberately the same shape `on_error: skip` leaves behind, so
downstream handling is uniform:

```json
{
  "value": null,
  "meta": { "disabled": true, "created_at": "...", "completed_at": "..." }
}
```

The per-effect `on_effect_start` / `on_effect_complete` hooks still fire for
the node, so observability sees the skip rather than a gap.

**Rules:**

| Situation | Behavior |
|-----------|----------|
| Disabled container (`dynamic` / `loop` / `if` / `reflector`) | The whole subtree is disabled — the container's node is written as disabled and nothing inside it runs (no child nodes appear at all) |
| Disabled `loop` body effect | Skipped in every iteration; `prime.<loop>.iter_<n>.<name>` is a skip node |
| Disabled `loop` `collect` target | Each iteration's slot is a skip node, and `prime.<loop>.collected.value` omits it — `collected` reports only values that were actually produced |
| Disabled effect inside an `if`/`else` branch | Skipped when that branch is selected; the branch's other effects run normally |
| A container's *condition* (`if:` on an `if` effect, `while:` on a loop) | Not disableable — it is a condition, not an effect, and a container with no condition has no defined branch. Targeting `<name>.if`, `<name>.while`, or `<name>.condition` fails profile validation with an actionable error. Disable the whole container instead |
| Unknown effect path | Fails profile validation, listing the orchestration's valid paths |
| Anonymous (transparent) `if`/`loop` | Contributes no path segment, so it has no address to disable — disable its individual named children instead |

**Downstream coherence.** A disabled node's `value` is `null`, so:

- Mustache templates referencing it render empty:
  `"report on <{{prime.goal.value}}>"` → `"report on <>"`
- CEL conditions that read it evaluate `False` — a `state.` read that is
  unset (missing, or resolving through `null`) and decides the result makes
  the whole expression `False`, and logs a warning naming the path. That
  covers comparisons (`state.prime.goal.value == "yes"`), sizes
  (`size(state.prime.goal.value) > 0`) and negative tests
  (`state.prime.goal.value != ""`) alike. Only a comparison with the word
  `null` [has an answer](#cel-null): `state.prime.goal.value == null` is `True`.

A run with no `--profile` is unaffected: `enabled` is never set from
orchestration YAML, so every effect compiles as enabled.

---

## State Path Addressing

A run's **shadow state** has the same keys as the orchestration: every effect writes to the path its name and position dictate, one segment per named container, and later effects read it there.

**The path of a value is the names above it, from the top**, and it is the same from everywhere: in the container that is still running, in an `if` branch, in a loop's body, in a template, a section, `{from: ...}` and CEL. A loop adds the pass: `prime.<group>.<loop>.last.<step>.value`. Inside a named loop's body the path of a step of the body begins with what is in the loop, `prime.<step>.value` (see [Referencing a sibling within an iteration](#referencing-a-sibling-within-an-iteration)).

Some paths look right and have no value. A template renders them empty, without an error, so `cof check` warns about them and names the path that has the value, if there is one:

- a step without the names of the containers around it: `prime.title` for the `title` in the group `drafts`
- a step of a loop without the pass, `prime.<loop>.<step>`, in the loop and after it
- `iter_<N>` and `last` of a loop in its own body, `prev` outside the loop or in one with `flow: tree`
- a step in another branch of a `flow: tree` around: the branches run at the same time and don't see each other
- a step that runs only after the one that reads it, unless the document turns `runtime.persistence` on: then the value of the run before is there
- a name that no step has: `prime.nope`
- an input that the document doesn't declare, if it declares any: `input.isue` for `input.issue`
- `state.` in a template: only expressions have that name

It doesn't warn about a name that two steps have, or about the documents that a run writes itself. The steps of a `reflector` read its own node and not the state, see [`reflector`](#reflector).

### Mustache Template Interpolation

Templates use Mustache syntax (`{{...}}`). Two kinds of references:

| Reference type | Syntax | Example |
|---------------|--------|---------|
| Caller-supplied input | `{{input.<name>}}` | `{{input.user_input}}` |
| Top-level effect output | `{{prime.<name>.value}}` | `{{prime.summarize.value}}` |
| Nested effect inside dynamic | `{{prime.<dynamic_name>.<child_name>.value}}` | `{{prime.pipeline.outline.value}}` |
| Loop iteration element | `{{<each.as>}}` or `{{item}}` | `{{topic}}` (when `as: topic`) |
| Loop iteration index | `{{_loop_index}}` | Zero-based index, available in both `each` and `while` loop bodies |
| The run itself | `{{_timestamp}}`, `{{_run_id}}` | [The time and the id of the run](#time-and-id-of-the-run) |

**Rules:**
- Never use `{{<name>.value}}` or `{{<name>}}` alone for effect outputs — always include the `prime.` prefix
- Never use a bare `{{<name>}}` for caller-supplied input — always include the `input.` prefix; a bare reference matching a declared `interface.inputs` name is a hard error from `cof check`, unless an effect in scope also has that name, in which case the effect wins and the input is unreachable bare (see [Bare sibling references everywhere](#bare-sibling-references-everywhere-not-just-inside-a-loopif))
- `{{prime.<name>}}` without `.value` is the whole step as JSON, with its times and its cost, and not its text. `cof check` warns: `` `{{prime.draft}}` is the whole step, with its times and cost. Its text is `{{prime.draft.value}}`. `` It doesn't where the name can mean something else (an input, the item of a loop, a key of the section around it; in a declared prompt every `{{<name>}}` can, so only `{{prime.<name>}}` has the warning there), nor for a group, a loop, a reflector or a `use` without `outputs`, which have their steps and no such value. Where a text builds JSON, the whole step is right as a value, outside of quotes, and has no warning: `{"draft": {{{prime.draft}}}, "n": 1}`. To hand on a whole step, use `{from: prime.<name>}`
- Nested effects always include their parent dynamic name in the path
- A malformed tag (`{{input.topic}`, a section closed under the wrong name) is an error from `cof check` and `cof run`, never text sent on as written
- **A whole list or dict renders as JSON.** `{{x}}`/`{{{x}}}` against a value that is a whole list or dict (not a scalar) renders the JSON text `json.dumps` would produce (`["a", "b"]`, `{"k": 1}`), not Python's `repr()` (`['a', 'b']`, `{'k': 1}`) — nested booleans/`null`/dates included, and an empty list or dict still renders (`"[]"`/`"{}"`), never collapsed to an empty string. A section (`{{#x}}...{{/x}}`) over a list or dict is unaffected: it still iterates or scopes, and an empty one is still falsy there. Scalars (a string, number, boolean, `null`) render exactly as before.
- **`{{.}}` in the section of a flag is the value around it.** In `{{#input.rows}}{{#done}}{{.}}{{/done}}{{/input.rows}}`, `{{.}}` is the whole row as JSON. `{{{.}}}` and `{{&.}}` are the flag itself there and write `True`, and so does `{{.}}` in the section of a flag inside that of another. For the row itself, write `{{{.}}}` before or after the flag's section, or go through the rows with a `loop`: its item has a name (`as: row`), and `{{{row}}}` is the same in every section.
- **The attribute fallback resolves only a date/datetime's own calendar fields.** A name is looked up in the current scope, then each enclosing scope — a dict key, a list index, or, on a `datetime.date`/`datetime.datetime` value, one of its own `year`, `month`, `day`, `hour`, `minute`, `second`, `microsecond` fields. Every other attribute is a miss and falls through to the next scope, like any missing key: a method (`{{#title}}{{title}}{{/title}}` over the string `"Intro"` reaching `str.title`; `{{d.isoformat}}` on a date reaching `date.isoformat`); `int`/`float`'s own `real`/`imag`/`numerator`/`denominator`; `tzinfo`/`fold`/`min`/`max`/`resolution`; or any dunder (`__doc__`, ...) — never Python's description of that attribute.
- **In prompt text, `{{x}}` does not HTML-escape.** A `prompt` effect's `template` and each `messages` entry's `content`, a `yield` effect's `template`, a declared `prompts:` entry, a prompt file (`{file: <path>}`, see [Prompt composition](#prompt-composition)), the question a model is asked by an `if`/`while` model template or a model-mode `expect:` template, and a decision-mode condition's `question`, `state` and `criteria` all render `{{x}}` exactly like `{{{x}}}`/`{{&x}}` — prompts are not HTML, so escaping would only corrupt the quoted text, code, JSON and XML-style tags they commonly carry. `{{x}}` HTML-escapes in exactly these places — tool `params`/`prompt`, `params_json`, a `use` effect's `inputs`/`inline`, an asset's `ref` — and nowhere else (a `report`'s `message`/`data`, a reflector's `prime_template` and a `label` don't escape either); use `{{{x}}}`/`{{&x}}`, or `{from: …}` in tool params and `use` inputs, there.
- **`{{> name}}` splices in a declared prompt or an effect's text** — see [Prompt composition](#prompt-composition) for the full rule. It works in exactly the fields the no-escape rule above lists apart from the `if`/`while`/`expect:` model templates and a decision-mode condition's fields, plus tool `params`/`prompt`/`params_json` and `use` `inputs`/`inline` (where it still HTML-escapes anything else in the same template). Anywhere else — an `if`/`while` model template, a decision-mode condition's `question`, `state` and `criteria`, an asset's `ref`, `expect.template` — a bare `{{> name}}` is still unconditionally an error, exactly as below.
- **A `{{> name}}` naming anything else is an error.** `cof check` reports it, naming the field and the tag; at run time the render fails without reading any file, and one reaching a run anyway (a generated reflector/decompose plan, a `use: inline` child) fails the same way under the effect's `on_error`. (chevron, the renderer Circuitry uses, would otherwise read `name.mustache` from the working directory — not from the orchestration's own directory, and not from any declared input — which is why Circuitry never hands it a template containing one.)

<a id="time-and-id-of-the-run"></a>
### The Time and the Id of the Run (`_timestamp`, `_run_id`)

Two names tell runs apart, for a file, a folder or a branch that each run makes anew:

| Name | What it is |
|------|------------|
| `{{_timestamp}}` | when the run started, in UTC, as `YYYYMMDD_HHMMSS`: `20261228_174602` |
| `{{_run_id}}` | a UUID: `99798500-b8fa-4d71-afc2-9999e340bd30`. Two runs can start in the same second, but never have the same id |

```yaml
- type: tool
  name: save
  provider: fs
  params: {mode: write, path: "out/{{_timestamp}}.md", content: {from: prime.draft.value}}
```

They stay the same from the first step to the last. Only templates have them: in CEL and in
`{from: ...}` they are an error. The document of a `use` doesn't see them, so give it one as an
input: `inputs: {time: "{{_timestamp}}"}`. Nor do the steps of a `reflector` and those of its plans.

**A new run has new ones**, also if it begins with a saved state: with `--state` alone, or with
the last state from `runtime.persistence`.

**A run that goes on in an earlier one keeps those of that run.** That is a run with
[`--resume`](#resuming-a-run-cof-run---resume), or with
[`--from` or `--set`](#run-from-a-step). So a later step finds the file that a reused step has
named by the time. If several runs go on one after the other, they all have those of the first.
If the saved state doesn't have them, or has something there that isn't text, the run gets new ones.

- **A step that runs again writes over the file of that name**, the one that the earlier run
  wrote. The same goes for two runs that go on in the same state.
- **The time isn't the one at which the step runs.** It can be from days ago. A step that needs
  its own time asks for it, with `date` in its command or with a [`clock`](#tool) step before it.
  `--resume` keeps such a step once it is done, like any other. If it has to tell the time anew,
  put it into a group with the step that needs it, and give that `resume: restart`.
- **`runtime.last_run` is always about the run itself**: `run_id`, `started_at`. That id is also the
  one in `--events`, in `runtime.persistence` and for plugins.

### CEL Expressions

CEL expressions (in `if.expr`, `while.expr` and the [`cel` tool](#cel-a-value-computed-with-cel)'s `expr`) evaluate against a root object named `state`.

| ✅ Correct | ❌ Wrong |
|-----------|---------|
| `state.prime.my_effect.value == "yes"` | `prime.my_effect.value == "yes"` |
| `state.prime.pipeline.step.value != ""` | `my_effect.value != ""` |

**Always use the full `state.prime.<name>.value` prefix in CEL expressions.**

#### The language

Expressions are evaluated by [cel-python](https://pypi.org/project/cel-python/),
a real [CEL](https://github.com/google/cel-spec) implementation, so the whole
language is available — not a subset:

| Construct | Example |
|-----------|---------|
| Comparison | `state.prime.score.value >= 0.8` |
| Boolean logic, negation | `state.input.a && !state.input.b`, `state.input.a \|\| state.input.b` |
| Ternary | `state.input.tier == 'pro' ? 10 : 1` |
| Field presence | `has(state.prime.summary.value)` |
| Missing or `null` | `state.prime.summary.value == null` ([more](#cel-null)) |
| Comprehension macros | `state.input.items.all(i, i.score > 0)`, `.exists(...)`, `.exists_one(...)`, `.map(...)`, `.filter(...)` |
| Standard functions | `size(...)`, `int(...)`, `string(...)`, `double(...)`, `matches(...)` |
| String methods | `state.input.url.startsWith('https://')`, `.contains(...)`, `.endsWith(...)` |
| Membership | `'admin' in state.input.roles` |
| List / map literals | `state.input.role in ['admin', 'owner']` |

CEL rules that surprise people coming from Python:

- **Equality is typed.** `1 == true` is `false`, and `'1' == 1` is `false`. Only
  `int`/`uint`/`double` compare across types (`1 == 1.0` is `true`).
- **Whole and decimal numbers compare, but don't count with each other.** `1 >= 0.8` is
  `true`. `7 / 10.0` is an error, and so is `state.input.n / 10.0` for a whole `n`. Write
  `double(state.input.n) / 10.0`: see [What is a number, what is a text](#cel-conversions).
- **The text of true is `true`**, and not `True`: see the same section.
- **`&&` / `||` / `!`, not `and` / `or` / `not`.** Python spellings do not parse.
- **`matches()` has the patterns of [RE2](https://github.com/google/re2/wiki/Syntax)**, and is
  true if one is anywhere in the text: write `^...$` for the whole text. `\w`, `\d`, `\s` and
  `\b` know only ASCII, so `'Zoë'.matches('^\\w+$')` is `false`; `\\p{L}` is a letter of any
  script. There is no lookahead, no lookbehind and no `\1`. The [`regex` tool](#tool) and
  `pattern` in a schema have the patterns of Python instead, where `\w` takes every letter.

Expressions are capped at 4096 characters and parsed once, then cached — a
loop's `while` expression pays the parser cost on its first iteration only.

Only `state` is in scope (plus `value` and `meta` in a `tool`/`use` effect's
`expect:`, see below). Values are converted into CEL's type system on the
way in, so an expression cannot reach a Python object's attributes, methods or
class; anything with no CEL counterpart reads as `null`.

Any other bare name is a compile-time error (`cof check`): CEL's own type
names (`bool bytes double int list map null_type string type uint`) and a
macro variable, inside its own macro's body (`all`, `exists`, `exists_one`,
`map`, `filter`), are the only other names a bare identifier may be. A state
namespace or a loop binding spelled without `state.` is still wrong, not
skipped — see [CEL scoping](#cel-scoping-what-statekey-may-name-at-each-nesting-level)
for the exact messages.

<a id="cel-conversions"></a>
#### What is a number, what is a text

`string()`, `int()`, `uint()` and `double()` turn one into the other. For these
values `cof` and electricity give the same:

| You write | You get |
|-----------|---------|
| `string(true)`, `string(1 == 2)` | `true`, `false` |
| `string(2.0)`, `string(0.1)` | `2`, `0.1` |
| `string(state.input.big)` for 1e21 | `1000000000000000000000`: never an exponent |
| `string(null)`, `string([1, 2])`, `string({'a': 1})` | an error. For a value that can be null, write `x == null ? '' : string(x)`; for a list, `size(x)` or a template |
| `string(duration('1.5s'))` | `1.5s`: always in seconds |
| `string(timestamp('2026-01-02T05:04:05.5+02:00'))` | `2026-01-02T03:04:05.5Z`: always in UTC |
| `timestamp(0)`, `timestamp(1767323045)` | the time that is so many seconds after the start of 1970, in UTC |
| `int('12')`, `double('1.5')` | `12`, `1.5` |
| `type(state.input.b)` as the result of a `cel` step | the name of the type, such as `bool` |

A type isn't a text: `type(x) == 'int'` is never true. Write `type(x) == int`.

A whole number goes from -9223372036854775808 to 9223372036854775807. A larger
one in an expression is an error of `cof check`.

**A whole and a decimal number compare with each other**, in either order:

| You write | You get |
|-----------|---------|
| `1 >= 0.8`, `0.8 <= 1`, `2 <= 2.0`, `1 < 2u` | `true` |
| `9007199254740993 > 9007199254740992.0` | `true`: `<`, `<=`, `>` and `>=` compare all digits |
| `1 == 1.0`, `1 in [0.5, 1.0]` | `true` |
| `9007199254740993 == 9007199254740992.0` | `true`, too: `==`, `!=` and `in` make both decimal, and beyond 9007199254740992 a decimal number doesn't have every whole one |
| `[1] == [1.0]`, `{'a': 1} == {'a': 1.0}` | `false`: in lists and maps the numbers must be of the same kind |

**CEL counts whole and decimal numbers only with their own kind.** A number with
a point or an exponent is decimal, also if it is `2.0`, and every other one is
whole:

| You write | You get |
|-----------|---------|
| `7 / 2`, `7 % 2` | `3`, `1`: a whole number, without the rest |
| `7.0 / 2.0` | `3.5` |
| `7 / 2.0`, `7.0 / 2`, `7 % 2.0`, `1 + 0.5` | an error |
| `double(state.input.passed) / 10.0` | a share, such as `0.7` |
| `1.0 / 0.0`, `-1.0 / 0.0` | endless: larger or smaller than every other number |
| `0.0 / 0.0` | no number: every comparison with it is false, also with itself, and only `!=` is true |
| `1 / 0` | an error |

The same goes for a value from the state. An input of `type: number` that is given
as `-e f=2` is whole, and as `-e f=2.0` decimal; so are `2` and `2.0` in JSON, and in
the reply to a prompt with `prompt_type: number`. So write `double(...)` around such a
value before you count with a decimal number. `cof check` warns where it can see
that two numbers are, or can be, of two kinds: with a number in the expression,
`size(...)`, or an input that is declared as `integer` or `number`.

**Some expressions only work in `cof`, and will be an error in a later release.**
CEL has no answer to them, and in electricity they are an error now:

| You write | Write instead |
|-----------|---------------|
| `int(state.input.b)`, `state.input.b * 2` for a yes or no `b`, which counts as 1 and 0 | `(state.input.b ? 1 : 0) * 2` |
| `state.input.s.exists(c, c == 'a')` for a text `s`, whose letters it goes through; also `all`, `exists_one`, `map` and `filter` | `state.input.s.contains('a')`, `state.input.s.matches('[a-z]')` |
| `int(' 12')`, `double('1_000.5')` | a text without the spaces and the `_`, from the step that it comes from |
| `int('0x1f')`, or digits of another script | a text with the digits 0 to 9 |
| `int(x)`, `uint(x)`, `double(x)` or `bool(x)` for bytes `x` | `int(string(x))` |
| `0.5 + 1`, `3.5 - 1`, `0.5 * 3`, which begin with the decimal number | `0.5 + 1.0`, `0.5 * double(x)` |
| `1 + 1u`, a number without a `u` and one with it | `1 + int(1u)` |
| `bool(state.input.n)` for a number, or for the text of one other than `'1'` and `'0'` | `state.input.n != 0` |
| `int(x)`, `uint(x)`, `double(x)` or `bool(x)` for an `x` that is null | `x == null ? 0 : int(x)` |
| `string(1, 2)`, `x.string()`; also with the other functions that make one value of another | `string(x)` |
| `duration('90s') * 2`; also `/`, `%`, and a minus before it | `duration(string(x.getSeconds() * 2) + 's')`, `duration('0s') - x` |
| `'%5d' % x` | `'a text ' + string(x)`, or a template |
| `timestamp('2026-01-02')`, `timestamp('2026-01-02T03:04:05')`; every text that isn't a date with a time and a zone | `timestamp('2026-01-02T00:00:00Z')`, `timestamp(state.input.day + 'T00:00:00Z')` |
| `duration('1d')`; also `duration(90)`, and more than 292 years | `duration('24h')`, `duration(string(90) + 's')` |
| `l.filter(i, i.name)`, `l.exists_one(i, i.name)`, where that isn't true or false, and counts as true if it isn't empty, 0 or null | `l.filter(i, i.name != '')`, `l.filter(i, i.count != 0)` |
| `getDate(t)`, `contains(s, 'a')`; also the other functions that belong to a value | `t.getDate()`, `s.contains('a')` |
| `l.contains('a')` for a list or a map | `'a' in l` |
| `l.min()` | `l.filter(a, l.all(b, a <= b))[0]` |
| `list(l)`, `map(m)`, `uint(t)` for a time `t` | `l`, `m`, `uint(int(t))` |

They still give the same result, with a warning. A run says it once for each
expression, however many passes a loop has, and names the step. `cof check` says
it before, where the expression shows it: with a literal, a comparison, or an
input that is declared as `boolean`, `string`, `integer` or `number`.

**In a few places the two engines aren't the same.** `string()` of a time or a duration
has at most six digits after the point in `cof`, and nine in electricity. Only electricity
takes a comma at the end of a list or a map (`[1, 2,]`), and a 60th second in a time.
`duration('1h 30m')` is an error in `cof` and one hour in electricity, which leaves out
everything from the first part that it can't read: write `duration('1h30m')`. And each
has its own limit for a very large pattern in `matches()`, such as `\\p{L}{500}`.

**`string(state.input.b) == 'True'` is never true.** It was in earlier releases
of `cof`, so a document that compares with `'True'` or `'False'` can take another
way now. A run warns about it, and so does `cof check` where the expression
shows it.

#### CEL scoping: what `state.<key>` may name, at each nesting level

`state.<key>` is a hard error at compile time (`cof check`) unless `<key>`
resolves to something actually in scope for the expression's exact position
in the effect tree:

| Nesting level | Legal `state.<key>` roots |
|---|---|
| Anywhere | `input`, `prime`, `runtime` |
| Inside a loop's own `body` (`each` or `while`), or a `while` loop's own `expr` | + `iter` — loop metadata, currently `iter.index` (0-based) and, in a `while` loop's own `expr` only, also `iter.count`. In `each.body`/`while.body`, `iter.index` is the current pass's own position. In `while.expr`, `iter.index` is the index of the *last finished* pass instead (-1 before the first pass, N - 1 after N passes have run — a pass failed under `on_error: continue` still counts), and `iter.count` is the same count without the offset (0 before the first pass, N after N have run) |
| Inside an `each` loop's own `body` | + the loop's `each.as` name, bound to the current element |

These loop-scoped names stack with nesting and are visible to *every*
`mode: cel` expression inside that body — a body `if`, a nested loop's
`while`, a conditional several containers deep — the same way Mustache's
`{{<as_name>}}` already resolves through nested `if`/`dynamic` wrappers.
They go out of scope the moment the loop returns: an expression after the
loop, or in a sibling loop, gets the same "not a state namespace" error as
any other undeclared key.

```yaml
- type: loop
  name: filter_scores
  collect: verdict
  each: {in: input.scores, as: score}
  body:
    - type: if
      if:
        mode: cel
        expr: "state.score >= 50"          # the loop's own `as` binding
      then:
        - type: prompt
          name: verdict
          template: "{{score}} at index {{_loop_index}} passes."
      else:
        - type: prompt
          name: verdict
          template: "{{score}} at index {{_loop_index}} fails."
```

**Nested loops shadow by depth, same as templates.** If an inner loop reuses
an outer loop's `as` name, `state.<name>` inside the inner body reads the
inner binding; back in the outer body, after the inner loop returns, the
same spelling reads the outer binding again. `iter.index` shadows the same
way — it always means *this* loop's own counter, never an ancestor's.

A name no enclosing loop declared is still a hard error, and the message
names what actually is in scope:

```
CEL expression at 'prime.effects[0].body[0]': 'state.other' does not name a
state namespace ('state' binds to the state root). Write
'state.input.other' for caller-supplied values or 'state.prime.other' for
effect outputs. Names bound by an enclosing loop here: iter, score.
```

See `learn/cel_showcase.yml`'s `filter_scores` loop for a runnable example.

**A bare name is the same hard error, worded for what it actually is.**
Writing a loop binding or a state namespace without the `state.` prefix
(`score` instead of `state.score`, `input` instead of `state.input`) parses
as CEL — it is just a different, undeclared name — so `cof check` reports it
with its own wording rather than the `state.<key>` message above:

```
CEL expression at 'prime.effects[0].body[0]': 'score' is a loop binding: in
CEL, write 'state.score'.
```

```
CEL expression at 'prime.effects[0]': 'input' is a state namespace: in CEL,
write 'state.input'.
```

Anything else undeclared — a typo, a name from the wrong scope — gets the
third wording, the same `Names bound by an enclosing loop here:` suffix when
there are any in scope:

```
CEL expression at 'prime.effects[0]': 'stat' is not defined ('state' is the
only root). Write 'state.input.stat' for caller-supplied values or
'state.prime.stat' for effect outputs.
```

The check reports the first such name in source order; it does not look at
function or method names (`nope(1)`, `x.nope()` are not bare-name errors —
see [What fails where](#what-fails-where) for what happens to those at run
time).

**The one exception: a `tool`/`use` effect's own `expect:` CEL.** Every CEL
site above binds only `state`. A `tool`/`use` effect's `expect:` (mode `cel`)
is the one place that is not true: it binds three roots — `value` and `meta`
(this effect's own result, bound directly, *not* `state.value`/`state.meta`)
plus `state` (bound the usual way). `expect: "has(value.prompt_id)"` reads
the effect's own output; `expect: "meta.status_code == 200"` reads its own
meta; `state.prime.other_step.value` still reaches another effect's output
the normal way if the check needs it. A path that isn't there is an error in
an `expect:`, and so a failed attempt, except in a
[comparison with `null`](#cel-null). See [`tool`'s `expect`](#tool-expect).

#### What fails where

`cof check` parses every `mode: cel` expression at compile time and rejects
what is not CEL, naming the effect and the expression:

```
CEL expression at 'prime.effects[0]' (effect 'gate'): expression does not parse
(not state.prime.x.value
 ^). Expression: 'not state.prime.x.value'
```

At run time an expression that cannot be evaluated — a bad `size()` argument,
an unknown function or method — **errors the effect** (`meta.error`) and
fails the run, the same as a failing tool effect. It never quietly takes the
`else` branch. Set `on_error: continue` on the conditional to opt into the
else-branch fallback explicitly; the error is still recorded on `meta.error`.
An undeclared identifier, function or method reaching run time (the check
above doesn't look at function/method names, so `nope(1)` or `x.nope()`
only fails here) is one line, never a dump of CEL's own internal state:

```
CEL evaluation failed for 'nope(1) == 1': undeclared reference to 'nope'
```

A missing map key, an out-of-range or wrong-type index, indexing a
non-container, division by zero and modulus by zero are the same one line in
both engines too — the key or index and the container's type, never the
container's own contents:

```
CEL evaluation failed for "state.input.m['zz'] == 1": no such key: 'zz'
CEL evaluation failed for 'state.input.l[5] == 1': list index out of range: 5
CEL evaluation failed for 'state.input.n[0] == 1': cannot index an int with an int
CEL evaluation failed for '1 / 0 == 1': division by zero
CEL evaluation failed for '1 % 0 == 1': modulus by zero
```

The same holds for every other case where the underlying library would
otherwise leak a Python/Rust implementation detail — an `int`/`uint`
overflow, a map literal's duplicate or invalid key, selecting a field on
something that has none, and `in` against a type it can't search:

```
CEL evaluation failed for '9223372036854775807 + 1 == 1': return error for overflow
CEL evaluation failed for "{'a': 1, 'a': 2}.a == 1": duplicate key: 'a'
CEL evaluation failed for '{[1]: 2} == {}': cannot use a list as a key
CEL evaluation failed for '[1, 2].zz == 1': cannot select field 'zz' on a list
CEL evaluation failed for '5 in 5': cannot apply 'in' to an int and an int
```

`+` is likewise defined between two lists only; a list plus anything else
fails the same way:

```
CEL evaluation failed for "[1] + {'a': 2} == [1]": cannot apply '+' to a list and a map
```

A map key of the wrong exact numeric type (an `int`-keyed map probed with a
`uint` or a `bool` of the same value) is also one line naming the mismatch,
not a silent miss — the two numeric types compare equal elsewhere in CEL,
but a map's own key lookup does not cross between them:

```
CEL evaluation failed for 'state.input.m[1u] == 1': cannot index a map with a uint
```

An expression nested deeper than 32 levels — parentheses, calls, list/
map/struct literals, member-access/index/method-call links, binary
operators, `&&`/`||` links, prefix `!`/`-`, a ternary (`?:`) and a
macro's own argument (`.map`/`.filter`/`.all`/`.exists`/`.exists_one`/
`has`) each count as one level — is rejected as soon as it compiles,
before any effect evaluates it, named the same way as any other check
error, never a parser dump or the whole expression quoted back:

```
CEL expression at 'prime.effects[0]' (effect 'gate'): expression is nested too deeply (limit 32)
```

The limit is the same number, the same depth count and the same message
on both engines — cof and electricity reject exactly the same
expressions, rather than each failing wherever its own recursion happened
to give out, which used to differ by shape and by Python version. An
expression that only exists at run time (a `use: inline` child rendered
from a template, or the `cel` tool's own expression from state) gets the
same check the first time it compiles, which is when that effect runs,
not when the parent document is checked.

Each link of a run of `&&`, `||`, `+` or any other binary operator counts
as one level on top of its operands' own depth, the same as a parenthesis
or a call, so a run of more than about 30 terms reaches the limit. Write
`x in [a, b, c, ...]` to test many alternatives instead of a long `||`
chain. A long, flat list or map literal is unaffected: its own elements
don't nest, however many of them there are.

Reading *unset* state is not an error: see
[Disabling Effects](#disabling-effects) — an unset read that decides the
expression's result makes it `False` and logs a warning naming the path.
A comparison with `null` is the exception, and has an answer:

<a id="cel-null"></a>

#### Is it there, and is it `null`?

A path that is compared with the word `null` is read as it is, and is `null`
when nothing is there:

| `state.input.vision` | `== null` | `!= null` | `has(...)` |
|----------------------|-----------|-----------|------------|
| is missing, or a part on the way to it is | true | false | false |
| is there, and `null` | true | false | true |
| has a value | false | true | true |

- **No warning, and no error with `strict: true`**: the question is about exactly
  that. `null` can stand on either side, and the comparison anywhere in an
  expression: `state.prime.feedback.value == null ? 'as it was' : 'changed'`.
- **In every expression**: `if`, `while`, the `cel` tool, `expect:` (there also
  for `value.x` and `meta.x`) and the `when` of a field of [`ask`](#ask-a-question-to-a-person).
- **Only the word `null`.** `state.a == state.b` with a missing `b` is an unset
  read, and so is `state.a > 3`, also beside a comparison with `null`:
  `state.a == null && state.b > 3` is `False`, with a warning about `b`, while `b`
  is missing.
- **`has()` asks something else**: whether the path is there, whatever it leads to.
- **A key in brackets has to be there**: `state.a['b'] == null` is an error
  if `state.a` is a map without a `b`, and true if `state.a` is missing or `null`.
  `state.a.b == null` is true for both.
- **What goes on after a text, a number or true or false** isn't missing but a mistake:
  `state.a.b == null` is an unset read for an `a` that is `'text'`.
- **A variable of a macro is no path of the state**: `state.items.exists(i, i.x == null)`
  is an error for an item without an `x`. Write `!has(i.x) || i.x == null`.

#### `strict: true` — when absent state must not pick a branch

The default is deliberate: a disabled node or an effect that has not run yet
reads as `False`, matching the way a template referencing one renders empty.
For a condition where a missing field silently choosing a branch would be
unsafe — an order-exit rule, a safety gate — set `strict: true` and an
unresolved read that decides the result raises instead:

```yaml
- type: if
  name: exit_gate
  if:
    mode: cel
    strict: true
    expr: "state.prime.tick.value.price <= state.input.stop_price"
  then:
    - type: tool
      name: close_position
      provider: webhook
      params: {url: "https://example.com/close"}
```

Without `strict`, a `tick` that failed to produce a `price` would evaluate the
whole condition to `False` and take the *no-exit* branch. With it, the effect
errors and `on_error` decides what happens next.

`strict` applies to `mode: cel` only, on both `if:` and a loop's `while:`, and
only to an unset read that decides the result — one a guard already routes
around never raises, strict or not:

```yaml
expr: "has(state.prime.score.value) ? state.prime.score.value > 0.8 : true"
```

The absent-state rule follows evaluation, not the raw text of the
expression: `has()`, the ternary `?:`, `&&`/`||` and the `all`/`exists`
macros guard a read exactly the way CEL defines those constructs — an
untaken ternary branch, the short-circuited side of `&&`/`||`, or an
`exists` element that already matched never triggers the rule, strict or
not:

```yaml
expr: "has(state.prime.score.value) && state.prime.score.value > 0.8"
```

`has(state.prime.score.value)` guards the one read it names; a path that
doesn't decide the result — because a guard or a short-circuit already
routed around it — is never a reason to collapse the whole expression.

### Loop Iteration Paths

Each loop iteration writes to an indexed path:
```
prime.<loop_name>.iter_0.<body_effect_name>.value
prime.<loop_name>.iter_1.<body_effect_name>.value
...
```

Reference a specific iteration from outside the loop:
```yaml
template: "First result: {{prime.explain.iter_0.summary.value}}"
```

**Outside the loop only.** `N` is a constant, so an `iter_<N>` path used inside
the body reads pass `N` during every pass — stale data rather than an error. To
read a sibling in the pass you are currently in, write `{{prime.<step>.value}}`;
see [Referencing a sibling within an iteration](#referencing-a-sibling-within-an-iteration).

When you mean "the final pass" — the usual case after a `while` loop or a
data-dependent `each` loop, where `N` is unknowable — don't guess `N`:

```yaml
template: "Final result: {{prime.explain.last.summary.value}}"
```

`last` is the last *completed* iteration's node, same shape as `iter_<N>` (deep
field paths work). A pass that errored under `on_error: continue`/`break` is
skipped in favor of the last one that finished; a loop that ran zero iterations
writes no `last` key, so the read renders empty exactly like a missing
`iter_<N>`.

`last` is not a second copy of that pass. During a run it *is* the `iter_<N>`
node, and saved state (`--out`, `--print`, the `--live-state` mirror) writes it
as a reference to the sibling key it names, so each loop's final pass is on
disk once:

```json
"explain": {
  "iter_0": { "summary": { "value": "…" } },
  "iter_1": { "summary": { "value": "…" } },
  "last": { "$ref": "iter_1" }
}
```

A tool reading a saved state file follows the reference itself
(`node[node["last"]["$ref"]]`). Circuitry does it for you wherever saved state
comes back in — a previous run's state passed with `--state`, the TUI's Runs
view — so `{{prime.<loop>.last.<step>.value}}` reads through it exactly as it
does in the run that wrote it. State files written before the reference form
hold `last` as a full copy of the pass; they still load as they always did.

**A value saved state can't encode as plain JSON** — an unquoted YAML 1.1
date or timestamp (parsed to a Python `date`/`datetime`), or `!!binary`
(`bytes`) — is written as its `str()` form instead of failing the write:
`2024-01-02`, `2024-01-02 03:04:05` (with microseconds or a UTC offset when
the value has them), `b'...'`. These can reach state several ways a document
author doesn't always write on purpose — a `reflector`'s own
`meta.iterations[i].parsed`, any effect's `meta.params_rendered`, a `use`
effect's literal (non-`{from: ...}`) inputs, or an `interface.inputs`
default with no declared `type:` (or nested inside an `object`/`array`
default) — and the rule is the same everywhere saved state is written
(`--out`, `--print`, the `--live-state` mirror, every `runtime.persistence`
backend's own snapshot, and the saved state `--resume` reads back) and in
both engines. A CLI `-e` value never reaches this: it always arrives as a
string. A `--resume`d run therefore sees that already-completed node's
recorded value as the string `--out` wrote, not the original date/bytes
value — the effect itself is not rerun, so this only affects reading the
saved record back, never what a rerun would produce from the
orchestration's own YAML. Anything else a value can't be encoded as remains
an ordinary error, same as `json.dumps` with no fallback at all — including
a non-string dict key (a date/bytes key is never stringified, in either
engine) and `!!set`.

### Iteration Bindings Inside Nested Containers

`{{<each.as>}}` and `{{_loop_index}}` reach every effect in the body, however
deeply it is wrapped — an `if` branch, a grouping `dynamic`, an inner loop, or
any combination of them:

```yaml
- type: loop
  name: outer
  each: {in: items, as: item}
  body:
    - type: dynamic          # grouping wrapper
      name: wrap
      effects:
        - type: prompt
          name: nested
          template: "sees: {{item.name}}"   # renders the current element
```

Inside a nested `dynamic`, its own children stay addressable by the short
sibling path (`{{wrap.nested.value}}`) as well as the absolute one, and a name
collision resolves to the nearer node — the dynamic's own child wins over an
outer binding of the same name.

---

## Labelling a Run

A run can carry a label. The document's own top-level `name:` is what the orchestration is called, and is the run's label: a Mustache template rendered once when the run starts, against a context holding only this run's resolved `input.*` — nothing has run yet. Plain text with no tags works too (`name: nightly report`). `--label "TEXT"` on `cof run` and `electricity run` is literal text, never rendered, that wins over the document's own `name:` for that run. A top-level `description:` sits beside it: plain text saying what the orchestration does, never rendered and stored nowhere; it changes nothing about a run.

```yaml
name: "ticket {{input.ticket}}"
description: Triages one ticket and drafts a reply.
interface:
  inputs:
    ticket: {type: string, required: true}
effects:
  - type: tool
    name: t
    provider: json
    params: {input: "1"}
```

```bash
cof run triage.yml -e ticket=412                 # label: "ticket 412"
cof run triage.yml -e ticket=412 --label "hotfix" # --label wins: "hotfix"
```

Either way, the result is cleaned the same way before it is shown anywhere: every whitespace run (line breaks and tabs included) collapses to one space; every control character and escape sequence (an ANSI colour code, an OSC title sequence, ...) is dropped; the result is trimmed and cut at 64 Unicode characters, with nothing appended; an empty result after cleaning means no label. A render failure — a malformed template that reached a run without `cof check` catching it first (below) — prints one warning on stderr and the run continues with no label, the same as every other render failure.

`cof check` rejects a `name:` that isn't a string, and a `name:` whose Mustache syntax doesn't parse, both naming `name` — the same way it rejects every other malformed template, before a run ever starts. `cof run` itself only enforces the type (a non-string `name:` or `description:` is a structural error naming the key, same as any other wrong-typed key); a syntax error that reaches `cof run` anyway degrades to the one warning above instead of failing the run, since a label is display text, not control flow. A top-level `label:` is refused when the document loads, by `cof check` and `cof run` alike, saying to use `name:` instead; an effect's own `label:` ([below](#labelling-an-effect)) is unrelated and stays.

Where it shows up: `--events`' `run_start` line gains a `label` field, right after `orchestration`; `runtime.last_run.label` appears in `--out` and `--live-state`. Both are present **only** when the run actually has one, so an existing `--events`/state file with no label is unchanged. `cof run --resume` re-renders the document's `name:` from the resumed run's own inputs, unless `--label` is given on the resuming invocation. Only the root document's `name:` counts — a `use` child's own `name:` is valid in its own file (`cof check` on it alone applies the same rules) but is never read, rendered, or surfaced when that document runs as a child.

### Labelling an effect

Any effect — not only the run as a whole — can carry its own `label:`, a Mustache template rendered right as that effect starts, against the same context its other templates see at that moment (inputs, earlier results, any enclosing loop's own bindings):

```yaml
effects:
  - type: loop
    name: parts
    each: {in: "prime.outline.value.parts", as: "part"}
    label: "{{part.name}}"        # rendered at the start of every pass; names that pass
    body:
      - type: prompt
        name: paint
        label: "paint {{part.name}}"
        template: "..."
```

On a loop, the template renders at the start of **every pass**, against that pass's own bindings (`as:`, `iter.index`), and names the pass — the loop's own `start` line carries no label of its own. Every other effect type that fires its own `start` (`prompt`, `tool`, `use`, `yield`, `dynamic`, `if`/`conditional`, `reflector`) renders once, right before that `start`. `report` has no `label:` of its own: it never fires `start`/`complete` at all.

Cleaning and the render-failure contract are the run's own label's, exactly (above): whitespace runs collapse to one space, control characters and escape sequences are dropped, the result is trimmed and cut at 64 Unicode characters, and an empty result after cleaning means no label. It never changes what runs — no path and no state key depends on it. A missing variable renders empty and warns about nothing, the same as any other template; a `label:` whose Mustache syntax doesn't parse but still reaches a run without `cof check` catching it first warns once and the effect runs anyway with no label — `cof check` itself rejects that the same way it rejects every other malformed template field on that effect. The whole rendered text is additionally run through the same shape-based scrub every string an event line or the state already carries goes through: a label that is exactly a token-shaped value (a JWT, a recognized API-key prefix) is replaced wholesale, where a run's own label (rendered before anything resolves) never could hold one; a token embedded in a longer label (`deploy <token>`) is not recognized and is not redacted. A label is display text, written to `--events` and the state — it is not a place for a secret.

Where it shows up: an effect's own `--events` `start` line gains a `label` field, right after `path`, only when it has one. A labelled loop's own pass also writes a `pass` line, right before that pass's first effect's own `start`, only when that pass's label isn't empty — see [`pass`](#watching-a-run-cof-run---events) below. An unnamed loop's own `pass` lines carry the path of the enclosing container it runs in, the same fallback a `decision` line's own path already uses for an unnamed `if`/`while` (above). In state, the effect's own `meta.label` carries it, only when it has one; a labelled loop's own `meta.pass_labels` is the list of its passes' labels so far, one entry per pass, `null` for a pass whose own label was empty. A tree loop's passes run concurrently and finish out of order, so while the run is still in progress, live state pads this list up to the highest index any pass has reached so far — a pass that hasn't started yet reads back as `null` too, the same as one whose own label genuinely rendered empty; the two are indistinguishable until the loop finishes and every pass's own entry is in. An unnamed loop has no node of its own, so it carries its label on its `pass` lines only, never in state. An unnamed `if` is narrower still: it has no event lines and no node of its own at all, so its `label:` is never rendered and never shown anywhere — name the `if` to show it. A document with no `label:` on any effect produces byte-identical `--events`/state to one compiled before this field existed.

---

## Watching a Run (`cof run --events`)

`cof run --events <file>` (also on `cof run-library`) writes a JSONL stream of
effect starts and ends as the run goes — one complete JSON line per event,
created or truncated before the first effect. `--live-state` shows a running
effect anywhere — a tree branch, a `use` child or a chain leaf — within its
own 0.5 s mirror interval of it starting: every effect republishes the live
state the moment it starts, not only when something it writes happens to
coincide with a coalesced write. `--events` reports every one of them the
instant it starts, from whichever worker thread runs it:

```json
{"v":1,"seq":0,"ts":"2026-10-08T19:56:22.433Z","ev":"run_start","run_id":"…","orchestration":"do-thing.yml","config":"config.json","engine":"cof 0.2.0","pid":4242}
{"v":1,"seq":7,"ts":"…","ev":"dispatch","path":"prime.each_tree","branches":3,"concurrency":2}
{"v":1,"seq":8,"ts":"…","ev":"pass","path":"prime.each_tree","iteration":0,"label":"slice 1"}
{"v":1,"seq":9,"ts":"…","ev":"start","id":8,"path":"prime.each_tree.iter_0.t_nap","label":"nap"}
{"v":1,"seq":12,"ts":"…","ev":"end","id":8,"path":"prime.each_tree.iter_0.t_nap","ok":true,"ms":1008}
{"v":1,"seq":20,"ts":"…","ev":"end","id":17,"path":"prime.parts.iter_2.part.first","ok":true,"ms":41230,"tokens_sent":3804,"tokens_received":789,"tokens_cached_in":0,"tokens_cache_write":3790,"cost_usd":0.0}
{"v":1,"seq":21,"ts":"…","ev":"report","path":"prime.each_tree.iter_0","level":"info","message":"Implementing slice 1","data":{"files":["a.py"]}}
{"v":1,"seq":30,"ts":"…","ev":"decision","path":"prime.gate","kind":"if","mode":"cel","branch":"then","values":{"state.input.n":5}}
{"v":1,"seq":40,"ts":"…","ev":"ask","id":24,"path":"prime.approve","countdown_ms":3600000}
{"v":1,"seq":41,"ts":"…","ev":"answer","id":24,"path":"prime.approve","from":"terminal","waited_ms":42000}
{"v":1,"seq":99,"ts":"…","ev":"run_end","ok":false,"error":"Interrupted (Ctrl-C/SIGINT)","signal":"SIGINT"}
```

| Field | Meaning |
|---|---|
| `v` | Format version, `1`. |
| `seq` | Strictly increasing in file order. |
| `ts` | Wall-clock UTC, millisecond precision. |
| `ev` | `run_start`, `reused`, `dispatch`, `start`, `pass`, `ask`, `answer`, `end`, `progress`, `report`, `decision` or `run_end`. A reader skips an `ev` value it doesn't know, so an older reader built before `report`/`progress`/`decision`/`pass`/`reused`/`ask`/`answer` existed still reads the rest of the stream fine. |
| `reused` | Sent once, right after `run_start`, by a run that starts [from a step of an earlier one](#run-from-a-step). `from` has the `run_id` of that run, the `step`, and the steps whose value was set (`edited`). The other fields say what is reused: `effects`, `ms` (the time that the steps took then), `tokens_sent`, `tokens_received` and, where there are any, `tokens_cached_in`, `tokens_cache_write` and `cost_usd`. No other line tells of the reused steps, and none of this is in the run's own totals. |
| `config` | `run_start` only, between `orchestration` and `engine` — after `label` when the run has one. The `--config` file's name (its last path component), the same form `orchestration` already uses -- `--config some/dir/config.json` writes `"config.json"`, never the directory. `null` when the run was given no `--config` (config discovery can merge more than one file, so there is no single path to name). Always present. |
| `label` | On `run_start`, right after `orchestration`: the run's own label — see [Labelling a Run](#labelling-a-run). On an effect's own `start`, right after `path`: that effect's own `label:` — see [Labelling an effect](#labelling-an-effect). On `pass`: that pass's own label (below). Present only when there is one; absent (never `null`) otherwise. |
| `pass` | Sent by a labelled loop (#861) at the start of every pass whose own label isn't empty, before that pass's first effect's own `start` — never for an unlabelled loop, or a pass whose label rendered empty. `path` is the loop's own path (named or not, the same fallback `dispatch`'s own `path` uses for an unnamed loop). `iteration` is that pass's own 0-based index; `label` is its own rendered, cleaned, scrubbed text. Carries no `id`: like `report`/`decision`, it fires neither `start` nor `end`, so it is never counted as work. |
| `id` | Unique per effect *instance* — a pass or a branch each gets its own, so `start`/`end` pair up even when several instances share a path (an unnamed loop body). An `end` whose `start` was not seen on this stream (a double-fire; the start predates this `--events` writer, which cannot happen for `cof` itself but is a rule any reader must handle) carries `id: null`, with no `ms`. |
| `path` | The absolute state path, as in `--live-state`. |
| `dispatch` | Sent once by a tree loop or tree `dynamic` before its branches start — the existing `concurrent_dispatch` callback, composed with (never replaced by) this stream. `branches` is the true branch count: the loop's item total, or the dynamic's `len(effects)`. `concurrency` is the ceiling the pool actually enforces — every branch when `max_concurrency` is unset (so `branches == concurrency`), else `min(max_concurrency, branches)`. A 3-item `each` loop under `max_concurrency: 2` sends `"branches":3,"concurrency":2`. Its `path` is always the absolute path its own `start`/`end` events would use — for a named loop, its own child path (`prime.outer.iter_0.inner` for a tree loop `inner` nested inside a tree loop `outer`'s pass `iter_0`); for an **unnamed** tree loop, which has no name of its own to carry a path, the absolute path of whichever container directly encloses its passes instead (the document root `prime`, a named ancestor, or a named loop's own pass node `prime.outer.iter_0`). Two unnamed tree loops dispatching one after another, at the same nesting depth, report that same path. A tree loop inside a `use` child's own document composes the same way: its `path` nests under the `use` effect's own absolute path exactly like its `start`/`end` events do (`prime.sub.fan` for a loop `fan` at the top of a child run as `sub`), never the child's own unnamespaced `prime.fan`. |
| `ok` | On `end`: whether the effect's `meta.error` is `null`. On `run_end`: whether the run succeeded. |
| `error` | Present only when `ok` is false: the first 500 characters of the effect's (or run's) error text, exactly as it appears in state. |
| `tokens_sent`, `tokens_received`, `tokens_cached_in`, `tokens_cache_write`, `cost_usd` | On `end` only, in this order, right after `ms` (and after `error` on a failed effect): what this one effect added to `runtime.last_run.totals` -- a `prompt`, an `agent` tool, a *named* model-mode or decision-mode `if`/`while`'s own condition call(s), a `tool`'s own *base* call, and a `tool` or `use` effect's own model-mode `expect:` check, summed over every attempt that ran one, retried ones included (see [Every attempt](#every-attempt-metaattempts)), can carry them. An **unnamed** `if`/`while` has no node of its own to carry a line at all, so its condition's tokens are in neither the totals nor any `end` line. A `use` makes no base call of its own, so its line carries these keys only from its own `expect:` check, none at all without one. Any other effect with no adapter call and no `expect:` check of its own (`dynamic`, plain `loop`/`if`) carries none either. Each key is present only when this effect's own `meta` has it, or its `expect:` check's attempts do (`<field>_total` read before the plain field, so a retried or fallen-back-from prompt's one `end` line carries the sum of every attempt) -- zero included, `null` never. For every finished run, the sum of every `end` line's own value for one of these keys equals that key on `runtime.last_run.totals`; for an interrupted run, the lines written so far are the figures so far. |
| `countdown_ms` | On `ask` only, and only with a `countdown`: how long the question will wait. The line comes when an [`ask`](#ask-a-question-to-a-person) step begins to wait for a person, with the `id` and the `path` of its `start`. |
| `from`, `waited_ms` | On `answer`: one line right before the `end` of an `ask` step that has its answer, also with the `id` and the `path` of its `start`. `from` says where the answer came from: `terminal`, `cof answer`, `osi`, `studio`, `countdown`, `answers` (`--answers`), `stdin` or `default`. `waited_ms` is how long a person was waited for, and the `end` has it too if it isn't 0. Neither the question nor the answer is in any line. |
| `warnings` | On a tool's `end` only, last: its `meta.warnings`, when it has any. |
| `signal` | On `run_end` after an interruption: `SIGINT`, `SIGTERM` or `SIGHUP`. |
| `limit` | On `run_end` of a run that one of its [limits](#limits-for-a-whole-run) stopped: `time`, `tokens` or `cost_usd`. |
| `level`, `message`, `data` | On `report` only: the [`report`](#report) effect's own rendered `level`/`message`/`data`. `data` is omitted when the report has none; when its compact JSON exceeds 16 KiB, `data_truncated` (that size, in bytes) replaces it instead — a named report still keeps the full value in the shadow state regardless. `report` never carries `id`: it never pairs with a `start`/`end`, since it fires neither — it is never counted as work. `path` is the report's own state path when it is named, otherwise the path of the container it runs in, the same fallback `dispatch`'s own `path` uses for an unnamed loop/dynamic. |
| `ms`, `tokens_received_estimate`, `chars_received`, `tokens_sent`, `tokens_sent_estimate`, `first_token_ms` | On `progress` only: a streaming [`prompt`](#streaming-adapters-and-a-prompts-live-progress) effect's own throttled update, the same figures `meta.live` carries (minus its timestamps and version). `id` is the open `start` instance for `path`, `null` when there is none. `ms` is time since that `start`; `first_token_ms` is `ms` at the first `progress` line for the instance's *current attempt*, held fixed for that attempt and reset when the next attempt (a retry) delivers its own first delta. Emitted only on a publish a delta caused — never on the write that starts or clears `meta.live` — so a non-streaming adapter's event stream is unchanged. |
| `kind`, `mode`, `branch`, `continue`, `iteration`, `values`, `unset`, `values_truncated`, `answer`, `probability`, `threshold` | On `decision` only: one line right after an [`if`](#if)/[`loop`](#loop) `while` condition evaluates, and before the branch it selects (or the pass it gates) starts — named or not. `decision` never carries `id`: like `report`, it fires neither `start` nor `end`, so it is never counted as work. `path` is the condition's own state path when it is named, otherwise the path of the container it runs in, the same fallback `dispatch`/`report` use. `kind` is `if` or `while`; `mode` is `cel`, `model` or `decision`, the condition's own `mode`. For an `if`, `branch` is `"then"`, `"else"`, or `null` when the condition raised under `on_error: fail`/`skip`. For a `while`, `continue` is the check's own boolean result (`false` when it raised), and `iteration` is the 0-based index of the pass it gates. For a `mode: cel` condition, `values` holds every `state.`-rooted path the expression read, in the order the expression reads them, that has a value, keyed by that path exactly as read (`state.prime.x.value`); `unset` (omitted when empty) lists, in the same order, every such path that had none. A path without a value that the expression only [compares with `null`](#cel-null) is in `values`, as `null`. An expression that reads `state` as a whole (`size(state)`, say) records `values: {"state": <the whole state>}` instead. `values`' compact JSON over 16 KiB is replaced by `values_truncated` (that size, in bytes) instead, the same rule `report`'s own `data` follows; `unset` is kept either way. For a `mode: model` condition, `answer` is the model's raw reply — the same value a named node's own `meta.answer` records. For a `mode: decision` condition, `probability` is the decision model's own number (`null` when it gave no usable answer) and `threshold` is where it was cut. `error` (the shared field above) is present when the condition raised, redacted and truncated the same way; a `while` on `error` always has `continue: false`, an `if` has `branch: null` under `on_error: fail`/`skip` and `branch: "else"` under `on_error: continue`. No line at all when the condition isn't evaluated — a `while` pass `min_iterations` forces, a `while` check `max_iterations` stops the loop before it ever runs, or a resumed run's one already-open pass. |

`run_start` is always the first line. `run_end` is always the last, written
only after `--live-state`'s own final write — seeing it means that final
snapshot is already on disk. A second Ctrl-C/SIGTERM/SIGHUP ends the process
at once (no cleanup), so no `run_end` is written; a reader treats end of file
with no `run_end`, plus a dead process, as aborted. A failure to write the
file (including an unwritable path) is logged once and then ignored — it
never fails the run, unlike `--live-state`, whose path must be writable up
front: its first snapshot write happens synchronously, before any effect
runs, so an unwritable path fails the run at the start.

Every program that a step starts finds the `run_id` in the environment variable
`CIRCUITRY_RUN_ID`. The step's own `env` can't change it.

---

## Resuming a Run (`cof run --resume`)

`cof run --resume last` (or `--resume <run-id>`, or `--state <file> --resume
<anything>`) continues an interrupted or failed run of the *same* document
from its saved state, instead of starting over. This is a different,
opt-in behavior from plain `--state`/persistence carryover (above and
[Loop Iteration Paths](#loop-iteration-paths)), which only seeds a run's
starting state and reruns every effect regardless of what already finished.

`electricity run` has the same `--state <file> --resume <anything>`,
`--resume last`, `--force` and `--last` flags, with this section's own
skip-and-continue rules applied the same way (everything below,
`resume: restart` included) — a state file either engine wrote resumes
on the other, and `--last`/`--resume last` read the same stash either
engine wrote (`~/.config/circuitry/last-run.json`), with the same checks
and messages: no previous run, an unreadable stash, a different
orchestration, no `--out`, a gone `--out` file, or a redacted `-e` value
refusing `--last`. Beside `--last`, the options that say how the run is
shown and saved count (`--out`, `--live-state`, `--events`, `--label`,
`--tail` and the like), and the stash keeps them for the next `--last` or
`--resume last`; any other option, or a document, is an error that names
it. `cof run --last --dry-run` is a look at the last run: like any
[dry run](#after-a-dry-run), it is no run itself for the next `--last`.
The stash also records the absolute working directory
the run itself used; a bare `--last` replayed from a *different* directory
resolves the stashed `orchestration`/`--config`/`--state` paths against
that directory (not the replaying invocation's own cwd) when they're
relative, and prints one line naming what it resolved — the same on both
engines. A stash written before this (with no recorded working
directory), or one replayed from the same directory it was written in,
needs no such resolution and prints nothing. `--resume <run-id>` works on electricity for
a run that waits for an answer. `runtime.persistence` stays refused there, so it refuses
the id of any other run the same way cof's own safety checks do (before anything runs,
writing no state, exit 1).

**What gets skipped, what reruns.** Every effect's node already carries
`meta.completed_at` and `meta.error` (see each effect type above). An
effect whose node shows `meta.completed_at` set and no `meta.error`
finished cleanly in the saved state — `--resume` skips it and reuses that
node exactly as saved, with no new adapter/tool call. The first effect that
never finished (the process died mid-flight — Ctrl-C, a crash) or that
failed, and everything after it **in the same chain**, reruns, in order,
same as a fresh run from there onward — positionally, not per effect: once
one effect in a chain didn't resume whole (whether it never finished, or
it failed and `on_error` absorbed the failure so the chain kept going),
every later node in that chain reruns too, even one that itself looks
finished. A later node's saved content either postdates the point this run
actually diverged from (stale, from an earlier `--state`/persistence
carryover) or was produced after an absorbed failure the chain is now
redoing differently — neither is safe to reuse. What the stopped run had left of
those steps [goes](#what-begins-again) before the first of them runs. What was there before that
run, from `--state`, and a value that `--set` gave stay, so that a step before them can read
it: until such a node reruns, it keeps its `value` and has no `meta`, so the state never shows it
as finished. A **tree**-flow dynamic's
children are each checked (and skipped) independently instead, since they
have no "later in the chain" to protect. A branch that didn't finish goes on
inside, by the same rules as anywhere else, if it has a name or is an `if`.

**A run that waited for an answer is different.** It was killed or put aside, so it hasn't ended,
and nobody has asked for another try. If it goes on, with `cof answer` or with the `--resume
<run-id>` of such a run, a step that had failed counts as ended, too: it isn't run again, and
neither is what came after it. Its failure stays what it was, for `on_error`, for a `finally:` and
for the exit code. A `finally:` goes on where it was as well. [After a
restart](./plugins/ask.md#after-a-restart) has the details. All of the rest here is the same for
both.

<a id="what-begins-again"></a>
**What begins again** finds what was there before it began the first time, and nothing that it
had left itself. So a run that goes on ends like a run in one go. That counts for a step, for a
loop without a name, for an `if` that takes its other branch now, for a pass with
another item, for a loop that has become shorter, and for a reflector that makes its first plan again.
A `while` without a name asks its first question without the answers of the stopped run, and
a sum that goes from pass to pass has no amount twice. Two things the state can't always say:

- **A value from `--state` that the stopped run had written over.** It is there again if several
  steps of the group [can write that node](#writes), or a loop without a name that hadn't ended. Otherwise
  the step that begins again finds nothing in its own place.
- **What was there before a loop without a name, in a state from version 0.4.1 or an older one.**
  If the loop had got to its second pass, its steps find what they had left there themselves, as they did in that
  version, and a warning names them. It is the same if you go on with `--force` after you have renamed, moved or
  removed a step of the loop, or if the loop had ended and you have added one. In a loop that
  hadn't ended, a new step at its end changes nothing. And if you have put in or taken out a step
  before the loop, it stands at another place, of which the state says nothing: then there is no
  warning either.

<a id="branches-that-share-a-name"></a>
In a `flow: tree` group that didn't finish, branches that have a step's name in common begin
again, also one that had finished, because the state has only one of the two steps. That counts
for steps in an `if` or a loop without a name, too, also in the part of an `if` that didn't run. A
question that was answered in such a branch is asked again. Give the steps different
names, and each branch is kept. If the group had finished, they are kept as well: a finished
document with `flow: tree` doesn't run them again. Only if one of them has an error in its node,
or in its [record](#unnamed-records), because `on_error` passed over it, do they begin again.

A **named** loop in **chain** flow (every `while`; an `each` loop not
running `flow: tree`) resumes at its first unfinished pass: finished
`iter_<N>` passes are kept untouched, and the loop continues from the
first pass that didn't finish — `collect:`/`last` see the kept passes
exactly as the original run left them. Which passes count as finished is
the loop's own record (`meta.completed_passes`, the contiguous prefix
starting at pass 0), not a guess from what the `iter_<N>` node happens to
contain — a pass interrupted partway through its body, or an unnamed `if`
in the body whose condition raised before writing anything, can leave an
`iter_<N>` node that holds some finished-looking children without the pass
itself having completed, and the loop's own record is what tells those
apart. The loop writes that record after each pass, when it fails, and also when the run is
interrupted (Ctrl-C, SIGTERM or SIGHUP, or a cancelled run): it records the
interruption as its `meta.error`, keeps the passes it finished, and lets the
interrupt carry on stopping the run.

The first unfinished pass continues *inside* its body when the saved state
holds its `iter_<N>` node (the run stopped partway through that pass): the
body effects that finished without error are reused, and the first one that
didn't reruns along with everything after it in the body, the same
positional rule as at the top level. A `while` loop runs that pass without
evaluating its condition again: the condition was true when the pass
started, and evaluating it against a half-updated state could end the loop
with the pass half done. Every later pass runs from its start, condition
first, as in a fresh run. A pass with no saved `iter_<N>` node (the run
stopped before it started, for example in the `while` condition check) also
runs from its start, condition first. In an `each` loop, [a pass belongs to its
item](#passes-and-items): from the first pass on that has another item now, all of them run again.

An `if` or a loop that runs again says nothing about the question that it
asked in the earlier run, with `--state` alone as well. If a condition gets no
answer this time, its `meta` has the error, and no `condition_result`,
`answer` or `probability` of an earlier run. A `while` loop that goes on in a
pass has none of them until it asks its next question. Only an `if` that
`--from` starts inside keeps them, because it goes on after that decision.

A **named** `each` loop with **`flow: tree`** finishes its passes in any order. It
notes each one that has ended well in `meta.finished_passes`, as soon as it
has, in the live state too. `--resume` keeps those, goes on *inside* each pass that had
begun, by the same rule as above, and runs the others. A pass that failed goes on inside
as well. The kept passes take no place in `max_concurrency`, and `collect:`, `last` and
`meta.progress` have them as after a run in one go.

<a id="passes-and-items"></a>
In both kinds of `each` loops:

- **A pass belongs to its item.** If the list has another item at that place now, the pass
  runs again from its start. If the passes run in turn, so do all after it, also those that had
  finished, because each can read the one before. A list that has become longer runs the new ones, and
  what a shorter one no longer has goes. To compare them, `meta.item_digests` has 16 digits of the
  SHA-256 of each item, and not the item itself. An item that is the same but stands at
  another place counts as another one.
- **A state from an older version** has less. With `flow: tree`, it has no `finished_passes` if it is
  from 0.4.1. Such a loop begins again, with what its finished passes did. If the passes
  run in turn, it has no `item_digests`. Such a loop goes on with the passes that it has, whatever their items are now.

An **unnamed** loop has no `iter_<N>` record at all (each pass overwrites the
last at the same path), so it reruns whole when it didn't finish, in chain and in tree flow. It
[begins with what was there](#what-begins-again) before its first pass.
An `ask` in it asks again then, whatever was answered, and `cof check` warns of it.
A finished one is skipped whole, named or not.

An `if` whose node already finished without error is skipped whole. One
that didn't finish evaluates its condition again (a `mode: model`
or `mode: decision` condition asks the model again). If the condition selects the branch the
saved node took (`meta.branch`), that branch continues at its first
unfinished effect, by the same positional rule; if it selects the other
branch, that branch runs from its start, and what the first one had left goes. This is the same for an **unnamed** `if`, whose record is in the group around
it (below). A `reflector` whose node already finished without error is skipped whole
too, keeping its saved value and the record of its generated plan. One
that was in a generated plan when its run was killed, waited for an answer or
ended there by `--until` goes on in that plan, by the same positional rule, and
the plan isn't made again. One that failed or was interrupted, or was still
planning, begins again with its first planning, which finds nothing of the earlier plans.

<a id="unnamed-records"></a>
**An `if` or a loop without a name** has no node of its own. The group around
it keeps its record instead, in `meta.unnamed`, under the place of the effect:

```json
"prime": {
  "meta": {
    "unnamed": {
      "1": {
        "type": "if", "steps": ["ask", "fix"], "branch": "then",
        "completed_at": "2026-12-27T09:18:53.120000+00:00", "error": null
      }
    }
  }
}
```

`"1"` is the second effect of the group (they are counted from 0). In a named
`if` the key begins with the branch (`then.0`), in a named loop with the pass
(`iter_2.0`), and in another unnamed one with that one's own key (`1.then.0`,
`1.body.2`). A loop's record has `passes`, the number of passes that finished,
in the place of `branch`, and `pass`, the pass that began last. Until it has ended without
an error, it can have `first_n`, too: the [number](#writes) of the first step of its first pass. If
[`--until`](#run-from-a-step) ended the run in an `if`, its record has `next`, the
place in the branch of the first step that the run didn't get to. `steps` are the
names of the steps in it. A resumed run uses a record only if the type and these names are still the same: with
`--force`, another effect may stand at that place. The effects of a `finally:`
leave no record, because they always run. A state from a version before these
records has none, and what comes after an unnamed `if` or loop runs again, as
it did in that version. A `use` whose own steps are in the state has the records of
its document in its own `meta`. If that document has
`flow: tree`, `meta.child_finished: true` can be there, too: the document had finished, even if the `use`
hadn't, because its `expect:` comes after that.

<a id="writes"></a>
**Several steps can write one node.** Each pass of a loop without a name writes the
nodes of the pass before, and a step in an unnamed `if` can have the name of another
one in the group. The node is then that of the step that ran last. Such a group, and no
other, says in `meta.writes` who that was, and keeps what it wrote over:

```json
"writes": {
  "plan": {"by": "0", "n": 1},
  "check": {
    "by": "2.body.0", "n": 3,
    "before": [
      {"by": "1", "n": 2, "to": 3, "node": {"value": "...", "meta": {}}},
      {"by": null, "n": 0, "to": 2}
    ]
  }
}
```

`by` is the place of the step, as in `meta.unnamed`, or `finally`. `n` is the order in
which the steps of this group began. Here the first step of the loop at place 2 was the third
to begin, and wrote over the `check` of the step at place 1, the second one. Before that,
there was no `check`.
`before` keeps only what a run needs that [starts from a step](#run-from-a-step), each at
the last time that it began, and not a history of every pass. As long as a loop without a name hasn't
ended well, it also has what was there before its first pass, marked with `for_loop`. An entry without `node`
says that nothing was there. A pass of a named loop has no `meta`, so its names are in
that of the loop, as `iter_2.check`. A resumed run reads there which of the steps have
finished. A prompt that has a whole group in it, as `{{prime.fix}}` does, also has these
records and the earlier answers in them. Name the values that it needs, if that is too much.

Inside a resumed pass or branch, the first effect that didn't finish
resumes the same way it would at the top level: a nested loop at its own
first unfinished pass, a nested `if` inside its branch, a `dynamic` at its
first unfinished effect, and a `use` inside its child (below), unless it
says [`resume: restart`](#resume-restart).

A `use` effect whose node already finished without error is skipped whole
too, *unless* its inputs, resolved now against the resumed run's own
inputs and state, no longer match its recorded `meta.inputs`: a changed
input reruns it, and so does everything after it in the same chain, by
the usual positional rule, the same as a `use` that never finished. The
comparison is exact: resolved the same way the child's own `meta.inputs`
was recorded, then compared as JSON values — a declared default filled in
or a declared type coerced counts as unchanged if the resolved value
ends up the same either way. A finished `use` with no recorded
`meta.inputs` at all — a state saved before this
check existed — has nothing to compare against, so it always reruns this
way, even with no `-e` given at all. Unaffected: a tree-flow branch
(below), and a `use` whose own saved node didn't finish (continuing
inside its child, above, follows #567's rules regardless of its inputs).
A resume whose own run inputs differ from the saved run's — any `-e`
value, not only one a changed `use` input came from — prints one
`WARNING:` line naming each changed input as `name: <old> -> <new>`
(Python `repr`), in the interface's declared order and then any
undeclared ones sorted, and says that every other finished effect keeps
its saved results; a resume whose run inputs are unchanged prints
nothing new. The document of a finished `use` isn't a reason to run it again: like any
other finished effect, it keeps its result, also if what it ran has changed since. The
run then warns, once for each such document, with its name and the path of the first
`use` that kept it, and so does a run with [`--from`](#run-from-a-step).
In a `use` that didn't finish, `--resume` continues *inside*
the child whenever the saved state holds the child's effects. It does if the
`use` was still running when the state was saved: the run was killed, waited
for an answer, or ended there by `--until`. After a failure or an interrupt, the state holds
them only with
[`runtime.state.record_children: true`](#complete-record-opt-in); without it, the child
reruns from the start, in a fresh state. Inside the child, the rules are the same as
at the top level: the child's finished effects are reused, its first
unfinished effect and everything after it in the same chain rerun, its
loops resume at their first unfinished pass, and a nested `use` inside it
continues inside its own child the same way, at any depth. It does so only
when the child would run the same document with the same inputs as the run
that left them: the child's content hash (`meta.orchestration_sha256`,
which covers the prompt files it references) and its resolved inputs
(`meta.inputs`) must both match what it gets now. If either changed, the
child runs from its start. So does a child whose output the `use`'s own `expect:` judged false
(`meta.expect.result`): reused whole, it would hand the same output to the
same check and fail again on every resume. An `expect` whose own model call
failed recorded no result, so the finished child is reused and only the
check runs again. A `use` with `retries` continues inside its child on its
first attempt only; a retry runs the whole child again, as always. If the `use` was
still running, the attempt goes on as the one that it was: those before it stay in
`meta.attempts`, and count for `max_attempts` and `meta.retries_used`. What their
`expect:` checks have spent is in the totals of the run that made them, not of this one. After a failure or an
interrupt, both are about the resumed run's attempts only. A `use` inside a resumed loop pass or `if`
branch continues inside its child by the same rules, at any depth, and so does one that is a
branch of a `flow: tree` dynamic (including a `flow: tree` root). A `use` inside a pass or
branch that runs from its start reruns from its start.

**When everything is done.** A resumed run that finds nothing left to do says so in a
warning, and when the last step had ended: `Nothing to do: this run had finished at
14:03.` It is a success, with exit code 0. The steps of the document's own `finally:` don't
count here: they run every time. If you had expected it to go on, `last` may not
be the run that you mean: one that was killed has saved nothing.

<a id="after-a-dry-run"></a>
**After a dry run** (`--dry-run`), everything is as it was before. It is never the last
run for `--last` and `--resume last`, saves nothing in `runtime.persistence`, and writes
its state only to an `--out` that is named with it: not to a profile's `out:`, and not to
the file that it goes on with, which `--out` and `--live-state` can't name either. So `cof
run doc.yml --resume last --dry-run --verbose` is a look at what is left to do: it names
those steps, and in the state that `--json` prints they have `meta.dry_run: true`. Recorders, such as
`jsonl`, hear of a dry run as of any other. If a run goes on with the state of a dry
run, or with one that a dry run of version 0.4.1 or earlier has written over, a step that
was only dry-run counts as not done, for `--resume` and for `--from`, and so do the groups
and loops around it.

<a id="resume-restart"></a>
**`resume: restart`.** A scope whose first effects acquire something its
`finally:` releases (start a server, take a lock, apply a migration) cannot
continue where it stopped: the stopped run's `finally:` already released it,
and the resumed effects would work against something that is gone. Set
`resume: restart` on such a `dynamic` or `use`. If its saved node finished
without error, it is skipped whole, as without the key. Otherwise (it never
finished, it failed, or it was interrupted, in its own `finally:` too) it
runs from its first effect in a fresh state: none of its saved children is
reused, and its `finally:` runs as usual at its end. A `use`
runs its child from its start, even when what the state has of it matches. This holds at any depth: such a scope inside a
resumed loop pass, an `if` branch or a `use` child restarts there. The
effects after it in the same chain rerun, as after any effect that did not
resume whole. `resume: continue` is the default and the behaviour described
above. Only `dynamic` and `use` take the key: `cof check` rejects it on any
other effect type and rejects any value but `continue` and `restart`.
electricity checks the key and honors it the same way, on a `dynamic` and on
a `use`.

**Where the saved state comes from.** `--resume` needs a saved state that
records each effect's `meta.completed_at`/`meta.error` and
`runtime.last_run.document_hash` — in practice, anything `cof run` itself
wrote:

| `--resume` form | Source |
|---|---|
| `--state <file> --resume <anything>` | that file, read directly — the value after `--resume` is ignored |
| `--resume last` | the `--out` file of the most recent run that got to its first step, found through the `--last` stash (`~/.config/circuitry/last-run.json`), shared by cof and electricity; that file already carries its own resolved `input.*`, so nothing from the stash's `-e` args is replayed on top of it |
| `--resume <run-id>`, of a run that waits for an answer | what the run has left beside its question when it was [put aside](./plugins/ask.md#after-a-restart). The beginning of the id is enough, and the document needn't be named. This is looked for first. The new run names the earlier one in `runtime.last_run.continues` |
| `--resume <run-id>`, of any other run | looked up in the orchestration's configured `runtime.persistence` backend, scoped to that same orchestration path — a run that *failed* is looked up and found here too, not only one that succeeded |

A run interrupted by Ctrl-C/SIGINT, killed by SIGTERM (`kill <pid>`, a
process manager, a system shutdown), or hung up by SIGHUP (closing the
terminal window, an SSH disconnect), is handled the same way a crash or an
ordinary failure is: `--out`, the `--last` stash, and `runtime.persistence`
(if configured) are all written before the process exits, so it is
resumable through any of the three sources above exactly like a run that
failed outright (the CLI still exits `130` for Ctrl-C/SIGINT, `143` for
SIGTERM, or `129` for SIGHUP, not `1`, so a script can tell them apart).
The same goes for a run that has reached one of its
[limits](#limits-for-a-whole-run), which exits `124`.
One signal doesn't always stop a run: while an [`ask`](#ask-a-question-to-a-person)
step waits for a person, a SIGHUP leaves it alone, and so does every SIGHUP after that
one. The run goes on without its terminal, and the question can be answered with `cof
answer`. (Under Windows, a console that closes ends every program in it.) A SIGTERM ends the
program then and puts the run aside: without its `finally:`, `--out` and the rest of the above,
because the run isn't over. It [goes on](./plugins/ask.md#after-a-restart) once the question
has its answer.
If a step ends by itself just as the signal arrives, it depends on the moment
whether its result is kept or `--resume` runs the step again. So a step that
must never happen twice, such as a payment, has to check for itself whether it
has already happened.
SIGTERM/SIGHUP are only caught this way for the duration of `cof run`/
`run-library` themselves, on the CLI's own main thread — an embedder (the
SDK, the MCP server, the REST host) driving a run from its own
process/thread keeps its own signal handling untouched. SIGHUP already
ignored (`SIG_IGN`) when `cof run`/`run-library` starts — e.g. launched
under `nohup`, which is exactly what sets that — is left alone entirely:
no handler is installed for it, so a hangup after that point does nothing,
the same as it would for any other `nohup`-launched process. A run that
saved nothing usable for any of these — no `--out`, no persistence, a
state file missing `runtime.last_run` (and so no `document_hash` to check
against) — fails `--resume` with a message naming exactly what's missing,
rather than silently starting fresh or skipping the content-hash check.

**Stopping a parallel step promptly.** The first SIGINT/SIGTERM/SIGHUP stops a
`flow: tree` `dynamic`/parallel `loop` the same way it stops anything
else, but faster: a branch that hasn't started yet never starts at all (no
node, no hooks — the same shape `stop_on_error` already gives a not-yet-
started sibling), and a branch already running is stopped outright — its
child process (the whole process group a tool like `shell` spawns, not
just its own pid) is killed, and killed again on every short poll until
the group is confirmed empty: a shell step whose own command forks a
further child right as the first kill lands (a shell running more than
one command, e.g. `cmd1; cmd2`, can do this even for a plain sequential
pipeline) can rarely survive that single kill, since the new child
joining its process group and the kill being delivered to it are racing
each other at the kernel level — the repeated kill catches it within a
fraction of a second regardless of which kill it survived, and stops
once the kernel itself confirms there is nothing left in the group to
kill. A signal that arrives while that child is still being started —
before this process has even learned its pid — ends it exactly the same
way, for a first signal: a cancelled run never leaves a process of its
own behind, nor waits for one with no deadline, no matter how early that
first signal lands. A second signal ends `cof` at once instead, and every
process of the run with it, also one that is being started at that moment.
Only a `service` that has its record goes on: a later `stop` finds it.
This covers every `shell`/binary-wrapping
tool and every HTTP call that goes through curl (every model
adapter's own prompt, `web_search`, `weather`, ComfyUI's REST calls). A
few steps the kill genuinely cannot reach finish on their own instead,
and only then does the run stop — the next step after one never starts,
but that step itself is not interrupted: an in-flight `mcp` call (the MCP
client does not watch for cancellation, so a branch blocked in one keeps
running until the server responds or its own timeout, regardless of the
signal), the `service` tool's own `start`/`stop` calls (a service is
meant to outlive the run, so cancelling the run must not orphan a
half-started or half-stopped one), and any plain Python-level step that
never polls back in. A signal counts from the moment it arrives, for a
branch too, however busy the computer is: no step of it, no attempt, no pass
and no question to a model starts after that, except in a `finally:`. (On
Windows, what starts before `cof`'s main thread gets its turn still starts. On
Linux, a step can still start in the instant in which another CPU is taking
the signal in, which is rare.)
Only a step the kill genuinely cannot reach (the three kinds listed above)
can still run past the signal, exactly as described above.
The main-thread handler keeps deciding exit codes and the
second-signal behaviour below. A killed
child is sent SIGKILL directly, not the SIGINT/SIGTERM the signal itself
carried, so a tool with its own graceful-shutdown handling (`ffmpeg`
finalizing a partial output) never gets the chance; running detached from
the terminal this way also means a step that needs one (an `ssh`/`sudo`
credential prompt, gpg's pinentry-curses) cannot use it. A step's
own `finally:` still runs in full (and reruns on `--resume`, like any
other `finally:`) even though the run it is cleaning up from was already
cancelled; the first signal to land while a `finally:` step is itself
running does not kill it either — that step finishes, every `finally:`
effect after it still runs, and only then does the run stop as
interrupted. A `dynamic` with `flow: tree` keeps what its branches have
done, as one with `flow: chain` keeps its steps: a branch that had finished is
there whole, and one that was stopped has its finished steps. The step that was
stopped in it has a `meta.created_at` and no `meta.completed_at`, and a branch
that never started isn't there. The `dynamic` itself has the stop as its
`meta.error`, and [`--resume` goes on from there](#resuming-a-run-cof-run---resume).
Branches that have a step's name in common
[begin again](#branches-that-share-a-name), because the state has only one of the
two. If only its `finally:` has a step of the
same name as one in a branch, what that branch did is kept, but after several
stops in a row it can run again.
A **named** `loop` with `flow: tree` keeps what its passes did in the same
way. One without a name begins again as a whole. A
*second* SIGINT/SIGTERM while this cleanup is still running ends the
process at once, with the same exit code and no traceback, rather than
waiting for cleanup to finish or escaping as an uncaught exception from
inside it — that immediate exit skips writing `--out`, the `--last`
stash and `runtime.persistence` the same way a SIGKILL would, so
`--resume` has only whatever the run's last completed step already
saved. SIGHUP never counts as that second signal: closing a terminal can
deliver SIGHUP to `cof`'s foreground job twice in quick succession rather
than once, and a further hangup, while the run is already stopping, is
simply ignored rather than racing the first one's own cleanup to that
immediate exit — a second SIGINT/SIGTERM still ends it at once as above.
SIGHUP stays ignored (not restored to whatever it was before) for the
rest of the process once any signal has cancelled a run, so a hangup
arriving after that point — while `--out` and the `--last` stash are
still being written (`runtime.persistence` is already written by this
point) — cannot kill `cof` before that finishes.

A resumed run writes its own `--out` back to the file its state came from
by default when neither `--out` nor a profile's `out:` says otherwise —
so `--state run.json --resume x` (with no `--out` of its own) still saves
progress back to `run.json`, rather than risking losing it all again on a
second interruption.

A run that is refused before its first step doesn't touch the file: because of a wrong
option, an input that is missing, a profile that isn't there, a failed preflight, a
consent that nobody gave, or a document that isn't valid. What an earlier run had saved
there stays, `--resume last` still means that run, and `state_out` in the
[summary](#interface) is `null`. (`--last` repeats what was typed last, so also the
command that was refused.) And if it can be seen before the first step that the file
can't be written, because it is a folder, is read-only, or would be in a folder where
nothing may be created, the run is refused for that.

The file that `--out` names is whole at any time. The state is written to a new
file beside it, `.run.json.<letters and digits>.tmp`, which then takes its
name. So a run that is killed at that moment, or finds the disk full, leaves
what an earlier run had saved there, and of several runs that save to the same
file the last one wins. (After a kill, the unfinished file can be left. Remove
it.) The file keeps its owner and its permissions, and a symbolic link stays a
link. What can't be replaced like this is written in place, so a kill at that
moment can cut it off: `/dev/stdout`, a named pipe, a file in a folder in which
`cof` may not create one, a file of another user, a file that is mounted by
itself (into a container, say), and, on Linux, a file with an access control
list. A hard link doesn't stay one: the other name keeps the old state. Into a pipe, use
`--quiet` with `/dev/stdout`, or the summary of the run comes after the state:
`cof run doc.yml --out /dev/stdout --quiet | jq .prime`.

**Safety.** `--resume` refuses to continue against a document that changed
since the saved run — it compares content hashes (`document_content_digest`),
so it also catches a referenced prompt file (`{file: ...}`) changing, not
just the orchestration YAML's own bytes — unless you pass `--force`. The documents that
it uses aren't part of this: one that hadn't finished begins again if it has changed, and
one that had finished is kept, with a warning (both above). A
saved state with no recorded hash at all refuses the same way, since there
is then no way to tell whether the document changed. A state saved by a
release before this digest existed still
resumes without `--force` too: the hash its own, now-retired algorithm
wrote is accepted as well, as long as the document genuinely hasn't
changed — with that old algorithm's own blind spot: it concatenated
referenced prompt files' bytes with no path label or length between
them, so moving bytes from the end of one `{file: ...}` prompt source to
the start of the next left it unchanged, and still does for a state
carrying it. The inputs come from the saved state, whichever form names it; an `-e` changes
the one that it names, with the warning described above. The persistence lookup for `--resume <run-id>` is also
scoped to the orchestration path you named, so a run-id from a different
document — or another project's persistence log reached by accident — is
never resumed.

<a id="run-from-a-step"></a>
### From a step, and up to a step (`--from`, `--set`, `--until`)

A finished run is a good place to try something: change one reply and see what
comes of it, or run one step again with another model.

```bash
# The review of the second pass runs again, and what comes after it.
cof run bug.yml --state run.json --from prime.fix.iter_1.review --out try.json

# That one step alone, and the question whether there is another pass.
cof run bug.yml --state run.json --out try.json \
  --from prime.fix.iter_1.review --until prime.fix.iter_1.review

# The review has the text of a file, and the run goes on after it.
cof run bug.yml --state run.json --out try.json \
  --set prime.fix.iter_1.review.value=@reply.txt
```

`electricity run` has the same three options, with the same results. It has no
`--dry-run`, and takes an earlier run from `--state <file>`, `--resume last` or `--last` only.

| Option | What it does |
|---|---|
| `--from <path>` | Everything before this step is reused as it was recorded: values, decisions, plans, passes, and a failure that `on_error` passed over. No question before the step is asked again. The step itself and all that comes after it runs. |
| `--set <path>.value=<value>` | The step counts as finished with this value, and the run goes on after it. Beside `--from` it changes a step before that one, and can be given several times. The step has `meta.edited: true` until it runs again. |
| `--until <path>` | The run ends after this step, and after the question that comes right after it: the `while` of the loop, if it is the last step of a pass, or the condition of an `if` that is next. |

**The path** is the step's place in the state, as in `--events` and `--live-state`:
a pass is `iter_0`, `iter_1`, and so on, a reflector's own steps are under
`inner`, and those of its plans under `generated.iter_0`. `--from` also takes a
group, a loop, a pass (`prime.fix.iter_1`) or a `use`, which then runs from its
start. `--until` takes them too, but for a pass, and ends the run after the whole of it. A path that isn't there, or that the run never got to, is an error that
names the ones that are there. If the run ended at a step before it, the error names that
one: start there.

**The value** of `--set` is text if the step's own value was text. For any other
step it is read as JSON if it is JSON, like the value of an `-e`. `=@reply.txt`
takes what is in the file, without the newline at its end. So a text that begins
with `@` has to come from a file. `--last` keeps what was typed, and leaves the value out if
the step, or a group around it, has the name of a secret (`token`, `password`), as for an `-e`.
In the state, it is a value like any other.

**The earlier run** comes from `--state <file>`, `--resume last`, `--resume
<run-id>` or `--last`, and its file is never written to: `--out` says where the
new state goes. If `--out`, `--live-state` or a profile's `out:` names that same
file, the run is refused before it starts. The inputs are those of the earlier run, and an `-e` changes one
for the steps that run now. Beside `--last`, `--from` and `--set` start from the
state that the last run saved with `--out`, and `--until` alone repeats the last
run up to that step. The run that they start is the new last run. A document
that has changed is refused as with `--resume`, wherever in it the change is;
`--force` goes on anyway. If a document that a reused `use` ran has changed, its result is
kept, and the run warns. With `cof run --dry-run`, you see what would be reused and
nothing runs or is saved.

**What the state says.** The run has an id of its own, and
`runtime.last_run.from` says where it comes from:

```json
"from": {"run_id": "ceaee062-...", "step": "prime.fix.iter_1.review", "edited": []},
"reused": {"effects": 9, "ms": 32014, "tokens_sent": 20110, "tokens_received": 1290}
```

What is reused isn't counted in `totals`, which are what this run has spent. And what the run
does again isn't counted as reused: neither the step that it starts from nor those after it,
whatever an earlier try, an earlier run, or the pass before in a loop without a name has left
in their place. A step whose value `--set` gives counts as reused, with what it had spent. A loop
only has the sum of what its `while` questions took, not each one. So if the run starts
in one of its passes, the questions before that pass are in neither. The
line `Reused:` at the end of `cof run` has it too, with the effects counted as in
[`Totals:`](#interface), and so does the `reused` line of
[`--events`](#watching-a-run-cof-run---events). A run that `--until` ended is a success, with
exit code 0. `runtime.last_run.stopped_after` names the step. If the run never got to the
step, it went to its end, and a warning says so.

**To go on after `--until`**, use `--resume`. Everything after the step then runs, also what
an earlier run had finished, if this one began with a saved state. `--resume` [follows its own
rules](#resuming-a-run-cof-run---resume) here, too: a loop without a name begins again, and
so does a step that failed, with all that comes after it. So a step that has sent a mail can
send it a second time. To go on right after the step, give it its own value with `--set`: that
is refused only in a group that [starts again as a whole](#starts-again-as-a-whole).

**Another model for one prompt**, without a change of the document, is a
[profile](profiles.md):

```yaml
# profiles/try.yml
effects:
  fix.review: {model: "qwen3:32b"}
```

```bash
cof run bug.yml --state run.json --profile try --out try.json \
  --from prime.fix.iter_1.review --until prime.fix.iter_1.review
```

<a id="starts-again-as-a-whole"></a>
**What starts again as a whole.** Some groups can't be entered in the middle. The
run then starts at the first step of the group, and a warning says so:

- a `dynamic` or `use` with [`resume: restart`](#resume-restart);
- a loop without a name whose passes run at the same time (`flow: tree`);
- a `flow: tree` group or loop that began on what was left there before, for example in the
  second pass of a loop without a name around it. A branch begins with nothing in it, so
  the state doesn't say what each of them had found;
- a `flow: tree` group in which more than one branch has a step of the same name. The state
  has only one of the two. `--resume` begins [only those branches](#branches-that-share-a-name)
  again, if the group didn't finish. Give the steps different names, and each branch is kept.

The step that you name has to be in the group all the same. `--set` in such a group is an
error, since its value would be lost.

In any other loop without a name, the passes write over each other, so a step in
it is always the one of the last pass. It finds what it found then, also what a later
step has written over since: the state [keeps that](#writes). The state of an older
version doesn't, so a run can't start in a group where steps write over each
other. The error names them, and says where a run can start. The same goes for the few
cases in which a second `--from` needs what the first one didn't keep.

A step in a `use` can only be named if the
state has the steps of its document
(with [`runtime.state.record_children: true`](#complete-record-opt-in), or because the `use`
hasn't ended), and if that document hasn't changed. In a `flow: tree` group or loop, the other branches
that finished are kept, also with a failure that `on_error` passed over: a step that reads
one of them by its full path finds its value now, where it found nothing in the whole run.
The ones that didn't finish run again from their start, and then what comes after the group.

If the step is in a `use` with `retries` and fails, the next attempt runs the whole document
again, also what comes before the step.

**What has changed since.** A profile can disable a step that is reused: it stays as it was
recorded. If a loop has fewer passes now than the one that the run starts in, because of an
`-e` or a lower `max_iterations`, the run ends with an error before anything of the loop has
run. No `on_error` passes that over.

**`finally:` runs as always**, also after `--until`, and can't be named in any of the three
options. That matters for a step that uses what the group's own `finally:` removes, such
as a copy of a repository or a server. The earlier run has removed it, and
`--from` that step finds nothing. Start at the step that makes it, or give the group
`resume: restart`: then every `--from` into it starts there. The same goes for files that a
reused step has written: nobody checks whether they are still there. A path with
`{{_timestamp}}` in it is the same one as in the earlier run, because the run
[keeps its time](#time-and-id-of-the-run).

**A reflector** goes on in the plan that is recorded, with `--from` and with `--resume`: also
if the run was killed in it, or waited for an answer there. `--resume` lets a reflector that failed
or was interrupted plan anew, and one that was still planning. Each planning writes over
what the one before left under `inner`, which the planner may read, so a run can't start in a
planning that has one before it in `meta.iterations`, or in a plan after which the reflector
planned again: the error says to start at the reflector. It says so, too, for a plan that
never ran, because it was refused or said that it was done, and for one with more steps than
`max_effects`.

**Tools.** Only the tools that a step still needs have to be there. A step that is
reused doesn't need its own any more.

---

<a id="run-as"></a>
## A Changed Text in Place of a Document (`cof run --as`)

A changed prompt can be tried without touching the document. Copy the document,
change the copy, and run that in the document's place:

```bash
cof run tries/changed.yml --as issue.yml

# Only the step whose prompt has changed, with everything before it from an earlier run.
cof run tries/changed.yml --as issue.yml --state run.json --out try.json --force \
  --from prime.draft --until prime.draft
```

The text comes from `tries/changed.yml`, which also says whether it is YAML or JSON.
Everything else is as if that text stood in `issue.yml`:

- **Paths.** `use: {path: tests.yml}`, `{file: prompts/voice.md}` and the `profiles` folder
  are those beside `issue.yml`. A document that uses `issue.yml` gets the file, not the
  text.
- **Names.** Messages, `cof check` and `--events` say `issue.yml`, and so does
  `runtime.last_run.orchestration_path`. Beside it, `runtime.last_run.text_path` says where
  the text came from. A run of a document doesn't have that field. A database from
  `runtime.persistence` keeps the run under `issue.yml`, too. A later plain run of
  `issue.yml`, one without `-e` or `--state`, starts from the newest state there: that can
  be the one of a try, with the try's inputs.
- **An earlier run.** With `--resume` and `--from`, the text is compared with the document
  of that run. If they differ, it takes `--force`, as for any document that has changed.
- **`--last`** repeats both, and reads the text again.

`issue.yml` itself is neither read nor changed. It needn't be there, but its folder has to
be. `cof check` has the same option, and so has `electricity run`.

Both are files: neither can be the name of a library's document. The text is your own,
like a document that you run by its path, also when `--as` leads into a library's folder.
What it uses from a library
[asks as always](./threat-model.md#9-capability-consent-for-a-document-that-is-not-the-users-own),
and a file out of the library cache can't be the text.

---

## Counting How Often It Is Right (`cof eval`)

`cof eval` runs a document on cases that are written down once, several times and with each
model, and counts how often what comes out is right. The cases are in a file of their own:

```yaml
of: refund.yml                # beside this file
until: leaving                # each run ends after this step
stand_ins: {reply: ""}        # this step doesn't run, and has this value
repeat: 10                    # 5 without it
enough: 0.9                   # the share that is good enough
cases:
  - name: says it plainly
    inputs: {mail: "Cancel my account. I am going to your competitor."}
    expect: "state.prime.leaving.value.result == true"
```

```bash
cof check refund.evals.yml
cof eval refund.evals.yml --model ollama/qwen2.5:7b-instruct --model ollama/molmo3:8b
```

- **`expect`** is a condition in CEL on the state of the run, like that of an `if`, or a list
  of which all have to hold.
- **A step that can do something outside of the run needs a stand-in**, by the table that the
  [consent for a document](./threat-model.md#9-capability-consent-for-a-document-that-is-not-the-users-own)
  uses: every tool that does more than compute or read a file, every `ask`, an `if` or a loop
  with `mode: decision`, and a prompt whose `params` let an agent use tools. Or the file names
  it under `runs:`. Otherwise nothing starts. Any other step can have one as well.
- **A stand-in is the value of its step.** The step never begins: nothing of it is rendered, no
  `expect` of it is asked, and nothing that is in it runs. Its `meta` has `stand_in: true`.
- **Steps are named** by their name, or by a path for one of several (`later.pay`), without
  `prime.` and without the passes of a loop. The steps of a used document are in the path of its
  `use`.
- **The runs leave no trace**: not for `--last`, not in `runtime.persistence`, and no runtime
  plugin hears of them.

[`cof eval`](./evals.md) goes through an example, and has every key and option, the format of
the results, and the exit codes.

---

## Patterns & Antipatterns

### Chain vs Tree

| Use `chain` when... | Use `tree` when... |
|--------------------|-------------------|
| Later effects need prior outputs | Effects are independent |
| Sequential processing pipeline | Parallel analysis of same input |
| Order matters | Order doesn't matter |

### Named vs Transparent Control

- **Named** loops and `if` effects record wrapper metadata (iteration count, decision result) to state — use when you need to inspect or reference the control structure itself
- **Unnamed** (transparent) loops and `if` effects execute without wrapper records — simpler, lower overhead

### Staged Prompts Over Single-Shot

For complex outputs, break into stages rather than asking the model to do everything at once:

```yaml
# Good: staged
- type: prompt
  name: outline
  template: "Outline the key points of: {{input.text}}"
- type: prompt
  name: expand
  template: "Expand each point: {{prime.outline.value}}"
- type: prompt
  name: finalize
  template: "Polish and finalize: {{prime.expand.value}}"

# Avoid: single-shot complex generation
- type: prompt
  name: result
  template: "Read, outline, expand, and polish this text in one shot: {{input.text}}"
```

### Same Name in Both If/Else Branches

Use the same inner effect name in both `then` and `else` so the consuming template works regardless of which branch ran:

```yaml
# Good
then:
  - type: prompt
    name: response        # same name
    template: "Admin: ..."
else:
  - type: prompt
    name: response        # same name
    template: "User: ..."

# Use downstream
- type: prompt
  name: display
  template: "{{prime.check_role.response.value}}"   # always resolves
```

### Loop `each.in` Must Be Root-Relative and Resolve to a JSON Array

`each.in` must be rooted at one of the three state namespaces —
`input.`/`prime.`/`runtime.` — or at a binding of an enclosing loop
(its `each.as` name), and must resolve to an array at runtime.
`input.*` is a first-class source, so the array does not have to come from a
`prompt_type: json` effect; a caller-supplied array works directly:

```yaml
# Good: caller-supplied array, no prompt needed
- type: loop
  each:
    in: input.topics   # caller passed an array under this input
    as: topic
  body: [...]

# Good: source is prompt_type: json producing an array
- type: prompt
  name: topics
  prompt_type: json
  schema: {type: array, items: {type: string}}
  template: "List topics as a JSON array."

- type: loop
  each:
    in: prime.topics.value   # resolves to an array
    as: topic
  body: [...]

# Bad: source is prompt_type: text — will fail at runtime
- type: prompt
  name: topics
  template: "List topics."   # returns text, not array

- type: loop
  each:
    in: prime.topics.value   # not an array
  body: [...]

# Good: an enclosing loop's binding — a nested loop over a field of the outer item
- type: loop
  each: {in: input.sets, as: s}
  body:
    - type: loop
      each: {in: s.crops, as: c}   # s is the enclosing loop's binding
      body: [...]

# Bad: not root-relative — both are hard errors from `cof check`
- type: loop
  each:
    in: topics               # bare key, no enclosing loop binds it — write input.topics or prime.topics.value
  body: [...]

- type: loop
  each:
    in: state.prime.topics.value   # state. is a CEL-only binding, not legal here
  body: [...]
```
