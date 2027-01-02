# Documentation map

Start with the [README](../README.md) for install, first run, and the mental model. Then:

## The language

- [**The Guidebook**](./guidebook/README.md) — the long-form tour: twenty chapters, from a first run to an agent that takes a bug report to a pull request. Also built as [PDF](./guidebook/circuitry-guidebook.pdf) and [EPUB](./guidebook/circuitry-guidebook.epub).
  - Start: [First run](./guidebook/01-first-run.md)
  - Part I, The machine: [Prompt](./guidebook/02-prompt.md) · [Dynamic](./guidebook/03-dynamic.md) · [State](./guidebook/04-state.md) · [Tools](./guidebook/05-tools.md) · [Errors](./guidebook/06-errors.md)
  - Part II, The machine steering itself: [If](./guidebook/07-if.md) · [Loop](./guidebook/08-loop.md) · [Reflector](./guidebook/09-reflector.md)
  - Part III, Documents and models: [Composition](./guidebook/10-composition.md) · [Configuration](./guidebook/11-configuration.md) · [Trust](./guidebook/12-trust.md) · [Complexity](./guidebook/13-complexity.md) · [Decomposition](./guidebook/14-decomposition.md)
  - Part IV, Running it: [Running](./guidebook/15-running.md) · [Watching a run](./guidebook/16-watching.md) · [Resuming a run](./guidebook/17-resuming.md) · [Testing](./guidebook/18-testing.md) · [Embedding](./guidebook/19-embedding.md) · [Issue to pull request](./guidebook/20-issue-to-pull-request.md)
  - Appendices: [Commands and options](./guidebook/options.md) · [Catalog of tools, adapters and recorders](./guidebook/catalog.md) · [Glossary](./guidebook/glossary.md)
- [Orchestration Reference](./orchestration-reference.md) — every field of every effect, state path addressing, and patterns and antipatterns.
- [Grammar](./guidebook/grammar.md) — the formal grammar, derived from `orchestration.schema.json`.
- [Troubleshooting State Paths](./troubleshooting-state-paths.md) — the workflow for a run that diverged, and the symptom table for loop paths.
- [Tools and their parameters](./tools.md) — every tool that a `tool` step can name: what it needs, which engine runs it, its parameters, and a short example.
- [Rules](./rules.md) — what must always or never happen in a run, whatever the models say: `cof check` proves it, or shows by which way it can go wrong.

## Running orchestrations

- [Named Profiles](./profiles.md) — per-run overlays: defaults, inputs, per-effect model/provider/enabled/routing, persistence.
- [Complexity Configuration](./complexity-config.md) — `runtime.complexity`: the scoring, routing, decomposition and splitting switches, their defaults, precedence, and errors.
- [Routing](./routing.md) — signals, band tables, the full model precedence ladder, a worked example, and what the scorer cannot see.
- [`cof score`](./score-command.md) — the static per-effect complexity preview.
- [Terminal UI](./tui.md) — `cof tui`: keymap and every view.
- [The Wizard](./wizard.md) — building orchestrations by talking; the turn contract and headless driving.
- [Library Sources](./library-sources.md) — `runtime.library.sources`: curation, folder, and GitHub sources behind `cof list/info/run/eject`.
- [Shared Library](./shared-library.md) · [Contributions](./shared-library-contributions.md) · [Growth](./shared-library-growth.md) — the publish-by-PR shared library and `cof fetch` / `cof run-library`.
- [CyberDiner Demo Runbook](./cyberdiner-demo-runbook.md) — a job-queue broker adapter, end to end.
- [The Agent Loop](./agent-loop.md) — `agents/agent_loop`: a tool-using agent made of a loop, a JSON prompt and read-only tool effects; its limits, and how to add write tools.
- [Circuitry Studio](./studio.md) — the desktop app, a preview: installing it on macOS, Windows and Linux, the first start, where things are, and removing it.
- [`cof eval`](./evals.md) — how often an orchestration is right, with each model: cases, stand-ins for the steps that must not run, the table, and what was better or worse before.
- [Recorders](./recorders.md) — what writes your runs down: files, databases, buckets, messages, logs and traces, each with its settings, in `runtime.record_to`.

## Extending

- [API Reference](./api-reference.md) — the public Python surface.
- [A recorder of your own](./plugins.md) — the hooks that it has, and how to name it in `runtime.record_to`; [ffmpeg](./plugins/ffmpeg.md) and [ComfyUI](./plugins/comfyui.md) tool parameters.
- [Adapter Conformance](./adapter-conformance.md) — the adapter contract and how to validate a new provider.
- [Postgres Persistence](./postgres-persistence.md) — the persistence backends in production.
- [Editor Highlighting](./editor-highlighting.md) — the VS Code grammar under `editor/`.
- [`surrealdb` tool](./plugins/surrealdb.md) — SurrealQL and record operations, env-only credentials, readiness and error mapping.
- [The old form of recorders](./runtime-plugins.md) — `plugins` and `runtime.runtime_plugins`, and what to write in their place.
- [Binary tools: `binary` and `env`](./plugins/binary-tools.md) — a machine-specific executable path and environment for `imagemagick`, `ffmpeg`, and the other subprocess-wrapping tools.
- [`agent` tool](./plugins/agent.md) — a delegated pi or Claude Code session as a tool effect: params, the result-file contract and its repair turn, what lands in state, and why it is not sandboxed.
- [`service` tool](./plugins/service.md) — start a background process, wait until it is ready, and stop exactly what was started (ownership records, port holders, `finally:` stop).
- [`systemone` tool](./plugins/systemone.md) — typed decisions (`noul`, `choice`, `score`) about a piece of state: host settings, `state_file` confinement, answer validation, error kinds and retries.
- [`notion` tool](./plugins/notion.md) — query and add rows, databases with several data sources, and what differs between versions of `notion-client`.
- [`web_search` tool](./plugins/web_search.md) — search with Brave, Tavily, Exa or your own SearXNG: which engine is used, the common options, and where a key goes.
- [`ask` tool](./plugins/ask.md) — a question or a form in a run: its fields, answers in the terminal, with `cof answer`, from a file, over stdin or from the defaults, and who may ask.
- [`sql` tool](./plugins/sql.md) — SQL on Postgres, SQLite, DuckDB, MySQL, SQL Server and ClickHouse: values that stay values, `read_only`, and what each kind needs. ([`postgres`](./plugins/postgres.md) is its old name.)

## Project

- [Architecture](./architecture.md) — runtime flow and the code paths behind it.
- [Stability & Versioning Policy](./stability.md) — what counts as public API and the semver rules for `0.x`.
- [Threat Model](./threat-model.md) — attack surfaces, mitigations, allowlists, and known limitations.
- [Testing Policy](./testing-policy.md) · [Test Matrix](./test-matrix.md) — what every change must cover.
- [Contributing](../CONTRIBUTING.md) · [Releasing](../RELEASING.md) · [Security](../SECURITY.md) · [Changelog](../CHANGELOG.md)
- [Product Requirements (v0.1.0)](./prd.md) — original product brief and MVP scope.

When adding a link here, append it at the end of its section rather than mid-list — parallel PRs then merge without conflicts (see [Contributing](../CONTRIBUTING.md#changelog-fragments)).
