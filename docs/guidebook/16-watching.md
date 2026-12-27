# Watching a run

Everything a run does is written down while it happens. This chapter shows where to look: on the terminal, in a file, in a stream of events, and in the monitoring you already have.

## On the terminal: `--verbose`

`--verbose` prints one start line and one result line per effect. A step inside a loop carries its pass as `[N]`, and a child effect of a `use` is labelled with the `use` that called it. The adapter on a prompt's line is the one the call actually went to, with a failed primary shown before the fallback that answered. The same run also warns when a `while` loop stops at `max_iterations` rather than on its condition. Library warnings — a malformed config, a failed template render, a plugin hook failure — print on stderr at `WARNING`, `INFO` under `--verbose` where a command has it; stdout stays clean for `--json`/`--print`.

## In a file: `--live-state` and `--events`

A tree branch, a `use` child, and a running chain leaf all show up in `--live-state` within its own 0.5 s mirror interval of starting -- every effect republishes the graph the moment it starts. `--events <file>` (also on `cof run-library`) is the complement: a JSONL stream of `run_start`, `dispatch`, `pass`, `start`, `progress`, `end`, `report`, `decision` and `run_end` events, one complete line per event, written the instant each effect dispatches and lands rather than on a 0.5 s timer. It is created (or truncated) before the first effect; a failure to write it is logged once and otherwise ignored and never fails the run — unlike `--live-state`, whose path must be writable up front for its first, synchronous snapshot write. `run_end` is always the last line, written only after `--live-state`'s own final write, and carries the interrupting `signal` (`SIGINT`/`SIGTERM`/`SIGHUP`) when the run was cancelled; a second signal ends the process at once with no `run_end` at all. An effect's own `end` line also carries whatever it added to `runtime.last_run.totals` -- `tokens_sent`/`tokens_received`/`tokens_cached_in`/`tokens_cache_write`/`cost_usd`: an effect carries exactly the keys its own entry in the run's totals has, never more -- so a watcher can total a run's spend while it still runs, without waiting for the totals the finished state carries. The orchestration reference's "Watching a Run" section has the full format.

## Messages of your own: `report`

A `report` effect is the orchestration's own voice: it renders a message (plus optional data from the shadow state) and publishes it without doing anything else — no model call, no retries, never a failure. `cof run` prints it as its own line, `▸ <message>` (styled as a warning when `level: warning`), above whatever else is printing, unless `--quiet`/`--json` is set; `--events` gets a matching `report` line. The console line only ever prints on an interactive terminal: never under `--quiet`/`--json`/`--tail`, and never when stdout is piped or redirected, the same auto-quiet check `cof run` already applies elsewhere; `electricity` has no such flags, so it prints the line only when stdout is a TTY. It never starts or ends — it isn't counted as work, so it never appears in `--verbose`'s own start/result lines and never adds to an effect count. A named report also lands in the state graph at its own path, the same as any other named effect; an unnamed one only ever shows up in `--events`/the console.

A report also reaches every loaded runtime plugin that implements the optional `on_report` hook, and `cof tui`'s Run view — both whether or not `--events` is set. See [Observability](#observability) below and [Terminal UI](../tui.md)'s own "Watching it run" section.

## A label for a run

A run can carry a label, distinct from osi's generated per-run name: the document's own top-level `name:`, what the orchestration is called, a Mustache template rendered once against its resolved inputs when the run starts (`{{input.ticket}}`, nothing else has run yet), or `--label "TEXT"` — literal text, never rendered, that wins over the document's own. Either way the result is cleaned before it's shown: whitespace runs (line breaks included) collapse to one space, control characters and escape sequences drop, the result is trimmed and cut at 64 characters, and an empty result means no label. A render failure (a malformed template that reached a run without `cof check` catching it first) prints one warning and the run carries on with no label. `--events`' `run_start` and `runtime.last_run` in `--out`/`--live-state` both carry `label` only when the run has one. `--resume` re-renders the document's `name:` from the resumed inputs unless `--label` is given; a `use` child's own `name:` is valid in its own file but never surfaces when it runs as a child. A top-level `description:` says what the orchestration does and changes nothing about a run; a top-level `label:` is refused when the document loads, saying to use `name:`.

## Observability

The run record *is* the observability. Three layers, from cheapest to most durable:

**The shadow state file.** `--out` at the end, `--live-state` as it happens, `--json` on stdout. Every effect's `value`, every `meta` — adapter, model, `model_reason`, `prompt_sent`, tokens, timing, error, fallback chain, complexity score and band, decomposition record — and `runtime.effective_settings.sources` saying where every setting came from. A loop's `last` is stored once, as a `{"$ref": "iter_<N>"}` to the pass it aliases ([the reference](../orchestration-reference.md#loop-iteration-paths)). The TUI's Runs view is a browser for exactly this file, and it links those references back.

**Lifecycle hooks.** Runtime plugins subscribe to `on_run_start`, `on_run_success`, `on_run_failure`, and the balanced per-effect pair `on_effect_start` / `on_effect_complete`. `on_effect_start` fires immediately *before* dispatch, carrying the node as it stands — the resolved model, the rendered prompt, the score — which is where a routing decision is observed at the moment it is made; `on_effect_complete` fires once `value` is final, including on failure. A `use` child's effects fire inside their parent's pair at namespaced paths. A `report` effect fires neither pair — it never counts as work — but fires its own optional `on_report` hook instead, carrying the same fields the `--events` report line does minus its envelope. Plugins observe; they never change control flow, and a plugin that raises any of these hooks is logged and isolated from the run (only the three run-level hooks' failures are also recorded under `runtime.plugins.events`). `cof run --events <file>` writes this same pair, plus `run_start`/`dispatch`/`pass`/`progress`/`report`/`decision`/`run_end`, to a JSONL file, for a watcher outside the process rather than an in-process plugin.

**Exporters.** Thirty-odd runtime plugins ship in-tree: OpenTelemetry, Sentry, Datadog, Honeycomb, Prometheus, Loki, CloudWatch, and the persistence backends — [the catalog](catalog.md#runtime-plugins) lists them. They are registered in config, not in documents.

## Anti-patterns

**A plugin that steers.** Runtime plugins observe. A plugin that mutates `prime` mid-run has broken the one property everything else relies on.

## See also

- [Orchestration Reference → Watching a Run](../orchestration-reference.md#watching-a-run-cof-run---events) — the format of every event.
- [Terminal UI](../tui.md) · [Runtime Plugin Catalog](../runtime-plugins.md) · [Plugin Extension Guide](../plugins.md).
