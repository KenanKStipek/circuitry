# Configuration

Capability lives in config, deliberately outside orchestration documents. A document describes *what to do* — the topology, the prompts, the conditions. Config describes *what can do it* — which adapter, which model, which timeout, which persistence backend. Keep the two apart and an orchestration written against a local 8B model this morning runs against a hosted frontier model this afternoon with no edit, and the [complexity router](13-complexity.md) can choose per prompt.

The rule of thumb: an orchestration in the curation library never sets `adapter:` or `model:`. Both fields are legal at the top of a document and on every prompt, and there are moments to use them — a step that must run on a specific model whatever the run says — but each one is a small hard-wiring, and the router steps around it.

## Where config comes from

Resolution is layered, each layer deep-merged over the last:

1. **Sane defaults** — `ollama` at `http://localhost:11434`, `llama3.1:8b`.
2. **Global config** — `~/.config/circuitry/config.json`.
3. **Project config** — `circuitry.config.json` or `config.json` in the working directory, once you have trusted it with `cof trust` (see [Trusting a project config](12-trust.md#trusting-a-project-config)).
4. **An explicit file** — `--config <path>` or `CIRCUITRY_CONFIG`, which *replaces* 2 and 3 rather than layering over them.
5. **Environment variables** — `CIRCUITRY_ADAPTER`, `CIRCUITRY_MODEL`, `CIRCUITRY_ADAPTER_URL`, `CIRCUITRY_COMFYUI_URL`, `CIRCUITRY_SYSTEMONE_URL`, the allowlists `CIRCUITRY_ENABLED_ADAPTERS` / `CIRCUITRY_ENABLED_TOOLS` / `CIRCUITRY_ENABLED_PLUGINS`, and `CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME` (see [Trust](12-trust.md#what-a-document-can-set)).

Two exceptions to "the last layer wins", both about a project config found in the working directory rather than named explicitly. First, trust: it applies only once you have run `cof trust` on it (or set `CIRCUITRY_TRUST_PROJECT_CONFIG=1`) — see [Trusting a project config](12-trust.md#trusting-a-project-config). Second, once trusted, it may *narrow* an allowlist the global config set, never widen it: its list is intersected with the global one, and `"enabled_tools": null` in a cloned repo does not re-open what your global config locked down; a warning names what was ignored. A file you name yourself — `--config` or `CIRCUITRY_CONFIG` — skips both checks and is trusted as written.

`cof run` and `cof check` print the config files and environment variables they resolved from on their `Config:` line; `cof doctor` lists them as `Config sources`. A discovered project file appears there even when it was skipped for lack of trust — as `(project, not trusted — skipped)` rather than `(project, trusted)` — so the line explains a missing setting as well as a present one.

`cof setup` walks you through creating the global file — it detects local backends and writes a working config, and an API key you enter for the optional `.env` it offers to create. Both `config.json` and `.env` are written mode `0600` in a directory created `0700`, tightening the mode of either file if it already existed looser; `cof doctor` warns if either is still group- or world-readable (e.g. from before this). `cof init` writes a project config and a `hello.yml` beside it, and trusts the config it wrote. `--yes` (plus `--adapter`/`--adapter-url`/`--model` to override any default) skips every prompt, for a Dockerfile `RUN` or a CI onboarding script. The generated `hello.yml` needs no model, no network and no API key — it runs a bundled zero-dependency `regex` tool effect, not a prompt, so it works immediately regardless of what adapter `cof init` just configured; reach for `learn/hello` (an actual prompt effect) once a model is set up. `cof doctor` tells you what the resolved config can actually reach.

Two example files ship in the package itself (and on GitHub) if you would rather write `config.json`/`.env` by hand than run the wizard: [`config.example.json`](https://github.com/kenankstipek/circuitry/blob/main/src/circuitry/bundled/examples/config.example.json) shows the documented keys below with realistic placeholder values, and [`.env.example`](https://github.com/kenankstipek/circuitry/blob/main/src/circuitry/bundled/examples/.env.example) lists every credential/endpoint environment variable a hosted adapter or tool plugin reads, one per line with a comment; a storage or observability runtime plugin's own env vars (Postgres, Datadog, Sentry, …) are documented per plugin in the [Runtime Plugin Catalog](../runtime-plugins.md) instead, since there are far more of them and the set grows with every new plugin. `cof setup` prints the installed path of both after it writes `config.json`/`.env`.

A local-first project config:

```json
{
  "default_adapter": "ollama",
  "default_model": "llama3.1:8b",
  "runtime": {
    "adapters": {
      "ollama": {
        "base_url": "http://localhost:11434",
        "timeout_seconds": 600
      },
      "openai": {
        "base_url": "https://api.openai.com/v1",
        "default_model": "gpt-6-luna"
      },
      "anthropic": {
        "base_url": "https://api.anthropic.com",
        "default_model": "claude-sonnet-5-6",
        "max_tokens": 4096
      }
    }
  }
}
```

`default_adapter` and `default_model` are the run defaults. `runtime.adapters.<name>` carries each adapter's own settings — base URL, socket timeout, token limits, and a default model that counts only [when nobody chose one](#when-nobody-chooses-a-model): the top-level `default_model` above goes to every adapter. API keys are *not* in this file: hosted adapters read them from the environment (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, and so on — a `.env` file works), and `cof doctor` names the missing one. Nothing credential-shaped is ever written into serialized state; the redaction layer scrubs it from `runtime.effective_settings` before it lands.

The `.env` `cof setup` writes is loaded automatically, before config resolution, by every host entry point: the `cof` CLI, the TUI, the MCP server (`circuitry-mcp`), and the REST trigger service. Only that one private file — never a `.env` in the working directory or a document's directory. A variable already set in the real environment always wins. If the file is not owned by you, or is writable by group or others, it is refused rather than loaded, with one warning naming the file and `chmod 600 <path>`; a file merely *readable* by group or others is still loaded, with the same warning. An entry whose key is empty, or whose key or value can never be set (`=` or a NUL byte in the key, a NUL byte in the value), is skipped with one warning naming only the key, and the rest of the file still loads — electricity's own port of this loader prints the identical line. `cof doctor` reports whether the file was loaded and the variable *names* it supplied, skipped because the environment already had them, or skipped as invalid — never a value. The SDK (`circuitry.api`) does not load it automatically: an embedding program owns its own environment (see [API reference](../api-reference.md)).

Other top-level keys you will meet later: `runtime.complexity` ([Complexity](13-complexity.md)), `runtime.persistence` and `runtime.plugins.<name>` — per-plugin settings such as MCP servers and a tool's `binary` ([Keeping and resuming runs](17-resuming.md), [Tools](05-tools.md), [Errors](06-errors.md)), `runtime.library.sources` and `runtime.state.record_children` ([Composition](10-composition.md)), `runtime.state.prompt_sent` — how much of each prompt's text stays in saved state ([State](04-state.md)), `runtime.state.parsed_stdout` — whether a `parse: json` step keeps its raw output in saved state ([the reference](../orchestration-reference.md#recording-parsed-stdout-runtimestateparsed_stdout)), `runtime.tools.timeout_seconds` — the default budget for `tool` effects, independent of any adapter's (see [Timeouts](#timeouts) below), `plugins` (runtime plugin identifiers), and the three allowlists.

## Which model actually runs

Config sets the default, but it is one voice among several. The full ladder for a prompt's model, most authoritative first:

```
a profile's per-effect model override
  > the effect's own model:
    > --model on the command line
      > a profile's run-level model:
        > a profile's per-effect routing pin
          > the complexity router
            > the document's top-level model:
              > CIRCUITRY_MODEL
                > project config default_model
                  > global config default_model
                    > the default of the adapter that is called
```

Everything above the router is a model a human named on purpose, and the router never overrules one. Everything below it is a default the router exists to replace. Two consequences worth stating: an effect's own `model:` beats `--model`, because `--model` sets the *run default* and a step that names its own model has opted out of the run default whoever supplied it; and a profile is how you retarget one step from outside the document without editing it.

Adapters resolve the same way minus the router: `--adapter` > profile > document `adapter:` > `CIRCUITRY_ADAPTER` > config.

The less usual part is that every one of these decisions is recorded. `runtime.effective_settings.sources` names the layer that supplied each setting — `cli`, `profile`, `orchestration`, `config`, `default`, or `router` — and each prompt's `meta.model_reason` says `explicit`, `default`, or `router`. You can reconstruct why a model ran from the state file alone, months later. `cof info <orchestration>` shows the resolved complexity settings and their provenance before you run anything.

## When nobody chooses a model

If none of these layers names a model, each call uses the default of the adapter it goes to, whether that is the run's own adapter, an effect's `provider:` or an entry of `provider_fallbacks`:

1. `runtime.adapters.<name>.default_model` from config;
2. else the adapter's built-in default, a model its provider serves (`gpt-6-luna` for `openai`, `claude-sonnet-5-6` for `anthropic`; [the whole list](https://github.com/kenankstipek/circuitry/blob/main/src/circuitry/default_models.py));
3. else no model at all for the adapters that pick one themselves: `claude_code` and `pi`, `cyberdiner` (its `default_tier`) and `host_claude` (the model of the Claude session);
4. else `llama3.1:8b`, for `ollama`, the local servers and every other adapter. `azure-openai` is one of these: its model is the name of your own deployment, so set one.

Providers retire models, so the built-in defaults change between releases of Circuitry, and the same document can then get another model with other prices and other answers. Name the model, in the document or in config, wherever that must not happen. When a provider no longer has a built-in default, the error says that nobody chose it and how to set one.

## Models are opaque strings

The runtime does not interpret model names. For most adapters they are provider model identifiers — `llama3.1:8b`, `gpt-6-luna`. For a broker they can be something else entirely: the [CyberDiner](https://github.com/KenanKStipek/CyberDiner) adapter is a job-queue LLM network, and there `model:` names a *capability tier* — `cheap`, `fast`, `good`, `good-fast`, `alpha` — that the network resolves to whatever is serving that tier. The adapter hides submit-and-poll behind the same synchronous `generate()` every other adapter implements, so the document neither knows nor cares. `cof list --models <adapter>` asks an adapter what it can serve.

Thirty-two adapters ship in-tree behind one `Adapter` protocol — hosted APIs, self-hosted servers (vllm, llama.cpp, LM Studio, TGI), aggregator routes (OpenRouter, LiteLLM), the CyberDiner broker, two coding-agent CLIs (`pi`, `claude_code`, below), and `host_claude`, the adapter that turns a Claude session into the model over MCP ([Embedding](19-embedding.md#the-mcp-server-a-claude-session-as-the-model)), and `scripted`, a no-network testing aid that answers from a replies file instead of a real model ([Testing](18-testing.md) covers the format). `cof list --extensions` prints the compiled-in set. [The catalog](catalog.md#adapters) lists them and covers writing one. The `llamacpp` adapter looks for llama.cpp's server on port 9931, the server's default since October 2026, and then on 8080, the one before it and the one in the project's Docker images; `cof setup` and `cof doctor` look in the same places. A `runtime.adapters.llamacpp.base_url` is used as it is.

## A coding-agent CLI's own login

Every other adapter needs an API key or a local model server. `pi` and `claude_code` need neither: each runs a coding-agent CLI — pi or Claude Code — headlessly for one completion and uses whatever that CLI is logged in to, such as a Claude subscription. The CLI's own tools are off, `claude_code` starts none of your MCP servers (`--strict-mcp-config`), and no session is saved; the prompt is just a prompt.

```json
{
  "default_adapter": "claude_code",
  "default_model": "claude-sonnet-5-6",
  "runtime": {
    "adapters": {
      "claude_code": { "timeout_seconds": 600 },
      "pi": {
        "binary": "pi",
        "thinking": "low",
        "timeout_seconds": 600,
        "unset_env": ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
      }
    }
  }
}
```

The model is the CLI's own name for it: a Claude Code model for `claude_code`, pi's `provider/id` (`claude-bridge/claude-sonnet-5-6`) for `pi` — so a prompt can pick either with `provider: "pi:claude-bridge/claude-sonnet-5-6"`. The CLI runs with your environment minus two things: the variables that would make it think it is part of a parent pi or Claude Code session — Circuitry may well be running inside one — and `unset_env`, by default `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`, so an exported key does not quietly replace the login you meant to use. Give it a generous `timeout_seconds`: a CLI retries a failing request on its own before it reports the error, and a timeout or a cancelled run stops the CLI and everything it started. `cof doctor` reports a CLI that is not installed as `binary:pi` or `binary:claude`; an auth failure or a CLI too old for the model fails the prompt with the CLI's own message. `prompt_type: json` works on both, and on `claude_code` the schema goes to the CLI itself (a schema that is not an object, such as `prompt_type: array`'s, is wrapped in one and unwrapped again). Tokens land in `meta` as usual, and the cost the CLI reports in `meta.cost_usd`. A CLI often picks its account from an environment variable, and a `prompt` effect has no `env`. To send some effects through another login, define an **alias**: a `runtime.adapters` entry whose `adapter` names `claude_code` or `pi`, with `env` and any of that adapter's own settings.

```json
{
  "runtime": {
    "adapters": {
      "claude_alt": {
        "adapter": "claude_code",
        "env": { "CLAUDE_CONFIG_DIR": "~/.claude-alt" },
        "timeout_seconds": 1800
      }
    }
  }
}
```

`provider: claude_alt` (or `provider: "claude_alt:claude-sonnet-5-6"`) then runs Claude Code with that variable set, in that one child process; `meta.adapter` says `claude_alt`, and an effect that names `claude_code` is unaffected. `env` is applied after `unset_env`, a leading `~/` is the home directory, and its values are kept out of saved state, events and error messages. An alias is host configuration like any adapter setting: a document run by path may define one (it is listed in "Applied host settings"), a limited document's is ignored. `cof doctor` checks an alias's own binary under its name.

An alias's target is not limited to `claude_code`/`pi` — it can be any adapter except `host_claude`, which is how several variants of one adapter coexist in one config. Two local OpenAI-compatible endpoints, say:

```json
{
  "runtime": {
    "adapters": {
      "desktop_a": { "adapter": "lmstudio", "base_url": "http://127.0.0.1:8765/v1" },
      "desktop_b": { "adapter": "lmstudio", "base_url": "http://127.0.0.1:8766/v1" }
    }
  }
}
```

`provider: desktop_a` and `provider: desktop_b` then each hit their own endpoint; neither needs a credential, since `lmstudio` itself doesn't. An alias of a provider that does need one (`groq`, say) reads that provider's own credential env var (`GROQ_API_KEY`) by default, but any keyed adapter — built-in or alias — can set its own `api_key_env` to read a different one instead:

```json
{
  "runtime": {
    "adapters": {
      "groq_team": { "adapter": "groq", "api_key_env": "GROQ_TEAM_KEY" },
      "gateway": {
        "adapter": "vllm",
        "base_url": "https://gateway.example/v1",
        "api_key_env": "GATEWAY_TOKEN"
      }
    }
  }
}
```

So two accounts of the same provider, or a gateway with its own token, can live in one config without clashing. `api_key_env` must be an environment-variable name, or, for an adapter that doesn't always send a credential (a self-hosted OpenAI-compatible one), the empty string for an explicit "no key"; `openai`, `anthropic`, `replicate`, `watsonx` and `azure-openai` always send one, so `""` is rejected for them too. `api_key_env` is honoured only from config — never from an orchestration document's own `runtime:` block, even a trusted one; a document's attempt is ignored with a warning (see [the threat model](../threat-model.md)). Every alias in the merged config is checked up front: `cof check` lists a broken one even if nothing uses it, and `cof run` fails the same way before the first effect — under an `Invalid adapter aliases:` block when the malformed `api_key_env` is on the alias's own block, or `Invalid adapter api_key_env:` when it's on a built-in adapter's own block.

The [Orchestration Reference](../orchestration-reference.md#coding-agent-cli-adapters-pi-and-claude_code) has the exact commands and every key, and [Adapter aliases](../orchestration-reference.md#adapter-aliases) the general rules.

## Profiles

A profile is a YAML file that overlays one run — defaults, inputs, per-effect overrides, persistence — without touching the orchestration. This one keeps every model call on this machine: a small local model reads the issue, a larger local model writes the patches:

```yaml
# profiles/local.yml
adapter: ollama
out: runs/local.json
inputs:
  repo: "."                      # merged under input.*; -e still wins
effects:                         # keyed by effect path, as in state minus the prime. root
  error:
    model: llama3.2:3b
  patch:
    model: qwen2.5-coder:14b
    provider: ollama
  pre_review:
    enabled: false               # switch an effect off for this run
  plan:
    routing: heavy               # pin to a named routing band (chapter 13)
persistence:
  backend: jsonl-file
  path: runs.jsonl
```

```bash
cof run issue_to_pr.yml --profile local
```

The effect paths are those of the agent's whole document, which [Issue to pull request](20-issue-to-pull-request.md) builds.

Profiles are discovered at `<orchestration_dir>/profiles/<name>.yml` first, then `<cwd>/profiles/<name>.yml` (the other way round for a document from a library, whose own profiles also don't get to say where a run is saved), and validated against a schema — an unknown effect path fails with the list of valid ones. `enabled: false` is the flagship: it turns a reflector's agentic planning off for one run and leaves everything else intact, writing a skip node in its place so downstream paths still resolve (to `null`). A container disabled this way disables its whole subtree; a condition (`if:` on an `if`, `while:` on a loop) cannot be disabled on its own — disable the container.

The recorded profile is enough to reproduce the run without the file: `cof run issue_to_pr.yml --profile-from-state ./runs/local.json` reconstructs it from `runtime.effective_settings.profile`. Redacted secrets are the exception — reconstruction refuses to replay a `***REDACTED***` sentinel and tells you to bring the file.

[Named Profiles](../profiles.md) has the full precedence rules and the persistence table.

## Preflight and allowlists

Every adapter, tool plugin, and runtime plugin implements a `check()`. Before the first model call, `cof run` runs the checks for every extension the orchestration references — the adapter is reachable, the plugin's binary is installed, the API key is set — and refuses to start a run that would fail halfway. `cof doctor` runs every check and reports; `cof doctor --generate` also makes a live model call. `--skip-preflight` bypasses the gate when you know better.

An adapter that only optional steps use does not block the run. When every prompt on an adapter has `on_error: skip` or `continue`, a missing credential for it is a warning, not a failure, and those steps skip. [The reference](../orchestration-reference.md#optional-adapters) has the exact rule.

The allowlists are the other gate: `enabled_adapters`, `enabled_tools`, and `enabled_plugins` in config (or their `CIRCUITRY_ENABLED_*` environment forms) restrict which extensions a run may touch. Unset means everything compiled in is available; set means an orchestration referencing anything else fails at validation, before any call. `cof check` follows the document's `use` children — `path:`, `ref:` and plain `inline:` — and applies the same lists to each. At run time every adapter and tool is checked again as it is built, which covers what no document text shows: a templated `inline:` child once it renders, reflector and decomposition plans, `--adapter`, the config's `default_adapter`, and a profile's `provider` overrides. Circuitry's own orchestrations are checked the same way: the decomposition planner runs the `json`, `validate_yaml` and `cel` tools, and the wizard (`cof wizard`, `cof gen`, the TUI's Chat view) runs `validate_yaml` and `cel`, so a set `enabled_tools` must list them for decomposition or the wizard to run. `cof run-library --service-profile` keeps the lists too. In a deployment that should never shell out, `enabled_tools` is where you say so. [Threat Model](../threat-model.md) covers the reasoning. [Capability consent](12-trust.md#capability-consent-for-a-fetched-or-referenced-document) is a separate, narrower gate for the same class of risk: an allowlist is a host-wide policy an operator sets once; consent is a per-document, one-time yes for a document that did not come from the operator's own disk.

## Timeouts

Three clocks, two of them in config. `timeout_ms` on an effect bounds that effect, rounded up to the next whole second if you give it a sub-second value — a budget like `250` never floors to an instant 0-second timeout. `runtime.adapters.<name>.timeout_seconds` in config bounds that adapter's own socket, for `prompt` effects — a large local model can need cold-load headroom well beyond any single effect's budget, which is why the example above gives ollama ten minutes. It is read for whichever adapter an attempt actually dispatches to, not just the run default: a prompt with `provider: ollama` (or a `provider_fallbacks` entry naming it) uses `runtime.adapters.ollama.timeout_seconds` for that attempt even when `default_adapter` is something else entirely. `runtime.tools.timeout_seconds` (default 300s) is the same idea for `tool` effects, and deliberately separate from the adapter's: a tool run on the no-op adapter, or a slow `ffmpeg` pass alongside a fast model, each get their own number instead of inheriting whichever adapter the run happens to be using. All three compose: the effect's `timeout_ms` is the one you tune per step; the other two are the ones you set once per machine. Not every tool plugin can actually be bounded this way — see the `tool` effect's [Timeout](../orchestration-reference.md#tool) section for which ones do. (`litellm`'s own timeout key is `runtime.adapters.litellm.timeout_seconds`, the same spelling as every other adapter; the earlier `timeout` key still works but is deprecated and logs a warning.)

## How much a tool may bring back

One `tool` step brings back at most 10 MB: in each stream of a program, in the body of an answer, in a file it reads. Over that it fails. `max_output_mb` is the setting, a number of megabytes, and like a timeout it can be set for one step, for one tool or for all of them:

```yaml
runtime:
  plugins:
    max_output_mb: 20      # every tool
    git:
      max_output_mb: 100   # this one
```

A step's own `params.max_output_mb` wins over both. Only a document from a library can't go over what you say here. The reference has [the whole rule](../orchestration-reference.md#tool-output-limit).

## Concurrency limits

`max_concurrency` on a `loop`/`dynamic` effect (see [Loop](08-loop.md), [Dynamic](03-dynamic.md)) only ever bounds that one container's own fan-out. Nest a few of those — a tree loop inside a parallel dynamic inside another tree loop — and the actual number of effects dispatching at once is the *product* of every level's own pool size, not any one of them. `runtime.max_concurrency` and `runtime.concurrency_groups` are the run-wide answer: one cap (or a set of named caps) shared by every `tool`/`prompt` effect dispatched anywhere in the run, regardless of which loop, dynamic, or `use` child it sits inside.

```yaml
runtime:
  max_concurrency: 4
  concurrency_groups:
    gpu: 1
```

`max_concurrency` here is a single pool: at most 4 leaf effects run at once, full stop, no matter how many containers are fanned out in parallel above them. `concurrency_groups` adds named pools on top of it — a `tool`/`prompt` effect opts into one with its own `group: <name>` field, and then waits for a free slot in *both* that group and the run-wide pool (if both are set) before it dispatches. This is how you protect something physically singular: one GPU, one ComfyUI worker, one third-party API that only accepts one request at a time — give its tool calls `group: gpu`, set `concurrency_groups: {gpu: 1}`, and every parallel branch that reaches one waits its turn, however deep the nesting above it.

Only `tool` and `prompt` — the leaves — ever hold a slot. A container never dispatches itself, so `group:` on one is rejected by `cof check`, and a `group:` naming something `concurrency_groups` doesn't define is too. This is also why nesting can't deadlock: a container never holds a slot its own children are waiting on, so a blocked leaf is only ever waiting on another leaf's own unconditional, eventual release. A blocked effect's own node shows `meta.waiting_for` (`"global"` or the group name) for as long as it's waiting, visible in `--live-state` and the verbose CLI output, cleared once it gets a slot.

Like every other `runtime:` key besides `complexity`/`state`, both settings are host-level: set them in `config.json`, or in the top-level document's own `runtime:` block if it's trusted (run by path — see [What a document can set](12-trust.md#what-a-document-can-set)). A document reached through a `use ref:`, a library name, MCP, or the REST trigger cannot set either, by the same rule that keeps it from repointing an adapter — a shared, physically limited resource is a host decision, not something any document that happens to run should be able to loosen.

See the orchestration reference's [Concurrency Limits](../orchestration-reference.md#concurrency-limits) for the full field reference.

## Anti-patterns

**Hard-wiring the provider.** `adapter: openai` at the top of a document that is meant to be shared. Put it in config, or in a profile.

**Reaching for `--model` to retarget one step.** `--model` sets the run default; a per-effect `model:` in the document beats it. Use a profile's `effects:` block to retarget a single step from outside.

**Trusting `PATH`.** The dev tooling is pinned in `requirements-dev.txt` so that green locally means green in CI. The same discipline applies to models: pin the model in config, not in memory.

## See also

- [Named Profiles](../profiles.md).
- [Library Sources](../library-sources.md) — `runtime.library.sources`.
- [CyberDiner demo runbook](../cyberdiner-demo-runbook.md) — a broker adapter end to end.
- [Concurrency Limits](../orchestration-reference.md#concurrency-limits) — `runtime.max_concurrency` and `runtime.concurrency_groups` field reference.
