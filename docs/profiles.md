# Named Profiles

A profile is a YAML file that supplies run-level defaults (adapter, model,
`--out` path), initial-state inputs, per-effect model/provider overrides, and
the persistence backend target for a single `cof run --profile <name>`
invocation — without editing the orchestration itself.

## File Layout

```
profiles/<name>.yml
```

Discovery order (first match wins):

1. `<orchestration_dir>/profiles/<name>.yml` — orchestration-scoped
2. `<cwd>/profiles/<name>.yml` — project-level

`.yml` and `.yaml` are both accepted. Orchestration-scoped profiles win over
project-level ones with the same name.

A document from a library (`cof run-library`, a remote source) is somebody
else's, so for one of those it is the other way round: your own
`<cwd>/profiles/<name>.yml` wins, unless that folder is itself in the library.
`cof score`, `cof info` and the profile editor in `cof tui` go by the same order.
A profile that came with such a document
still applies when you have none of that name, except its `out:` and
`persistence:`, which are ignored with a warning: where a run is saved is for
you to say. It is part of what you approve when such a document
[asks for your consent](./orchestration-reference.md#effect-types), so that is
asked again when it changes, and it is found by its plain name only, not by one
with a `/` in it.

## Format

```yaml
# profiles/fast.yml
adapter: ollama            # optional run-level default adapter
model: llama3.2             # optional run-level default model
out: runs/fast.json         # optional default --out path
inputs:
  topic: "circuit design"   # merged into state["input"] (CLI -e wins)
effects:                    # keyed by dotted effect path, as in state
  summarize:
    model: cheap
    provider: cyberdiner
  deep_analysis:
    model: good-fast
  my_reflector:
    enabled: false           # do not execute this effect for this run
persistence:                 # where this run's state snapshot lands
  backend: jsonl-file
  path: runs.jsonl
```

Validated against
[`src/circuitry/schema/profile.schema.json`](../src/circuitry/schema/profile.schema.json)
(JSON Schema Draft-07). Unknown top-level or per-effect keys fail with an
actionable schema error. Effect paths under `effects:` are additionally
checked against the target orchestration — an unknown path fails with the
list of valid paths for that orchestration.

Effect paths follow the same dotted convention as runtime state paths
(`prime.<effect>.value`, minus the `prime.` root) — e.g. `summarize`, or
`my_dynamic.child_effect` for an effect nested inside a named `dynamic`
container. Anonymous (unnamed) `conditional`/`loop` wrappers are transparent
and contribute no path segment.

## Precedence

`model` and `adapter` resolve as:

```
CLI > profile > orchestration > project config > global config > default
```

`CLI` here is `cof run --adapter <name>` / `--model <name>` (also available on
`cof run-library`, which also now accepts `--profile`, `--skip-preflight`,
`--scoring`/`--routing`/`--decompose`/`--split`, and `--explain-routing` — the full set
`cof run` offers, minus `--profile-from-state` and `--last` itself).
Environment variables (`CIRCUITRY_ADAPTER`,
`CIRCUITRY_MODEL`) overlay the *config* layer, so a profile beats them and a
flag beats both.

(Project config already layers over global config before this — see
`resolve_config` in `circuitry.cli.config`.) A run with no `--profile` is
unaffected by this feature — profile resolution is skipped entirely.

`inputs` are merged into `state["input"]` as a base layer; `--state`
and `-e` values always win over profile inputs. A resume that has already
hydrated `input` from persistence keeps the hydrated values — profile inputs
only fill in keys that are still unset (`setdefault`, not overwrite).

`out` resolves as:

```
--out flag > profile > (no file written)
```

There is no orchestration or config layer for it — `--out` has never had
one. A profile's `out:` only supplies a default for runs that don't pass
`--out` explicitly; the flag always wins. A dry run (`--dry-run`) doesn't write to it:
what is saved there is of a real run. See
[Persistence](#persistence) below for why this is a separate key from
`persistence:` rather than a fifth backend.

## Per-Effect Overrides

`effects.<path>.model` / `effects.<path>.provider` are applied as a
compile-time overlay: after the orchestration compiles to its `*Definition`
tree, matching nodes are rebuilt via `dataclasses.replace` (the tree stays
frozen/immutable — a new tree is returned, nothing is mutated in place).
Overrides targeting an effect type that has no `model`/`provider` field
(a `dynamic`, a `loop`, an `if`, a `reflector`, ...) are a no-op for that field.

### A `use` step

A profile names the steps of the document that you run, and can't name one in a
document that it calls. What it says for the `use` step counts for all of that
document:

```yaml
# profiles/large.yml
effects:
  repair:                  # a `use`
    model: qwen4
    provider: ollama
```

- `model` is the one for every prompt and every `mode: model` condition in the
  called document, and in the documents that that one calls. A step there that
  names its own `model:` keeps it. It beats `--model` and the
  [complexity router](routing.md#precedence). `meta.model_reason` of such a
  prompt is `profile`.
- `provider` is the adapter there, in place of the run's. A step that names its
  own `provider:` tries that one first, as always. `adapter:model` names both.
  With a `provider` alone, the model is the one of the run, if somebody chose
  one, or that adapter's own default.
- The `use` step's own `expect:` still asks the run's model, and `routing` has no
  effect on a `use`.

## Per-Effect Routing Control

`effects.<path>.routing` controls how the [complexity router](complexity-config.md)
treats a single effect, without touching the orchestration or the project/global
config:

```yaml
# profiles/mixed-routing.yml
effects:
  draft_outline:
    routing: false      # opt out — always dispatch on the model this effect
                         # would use with routing switched off entirely
  final_polish:
    routing: premium     # pin to the named band in runtime.complexity.routing.bands,
                          # bypassing score-based band selection
```

- `false` opts the effect out of the router. It dispatches on its own `model:`
  if it has one, otherwise the run's default model — exactly as if routing
  were off for the whole run, just scoped to this one effect.
- A non-empty string pins the effect to the routing band of that name from
  `runtime.complexity.routing.bands`. The named band must already exist —
  a profile pins an *existing* band, it does not define new ones. An unknown
  name fails the run before anything dispatches, with the list of valid band
  names.
- `routing: true` and any other non-boolean, non-string value fail schema
  validation the same way an unknown key does.

Precedence, most specific first:

```
this effect's model (or a locked run default) > routing pin > the router's own score-based choice
```

A `routing` pin is itself overridden by an explicit `model` — this effect's
own `model:` override (above), or a run-level `model:` pinned by `--model`
or the profile's own top-level `model:` — the same rule the router already
follows for an unpinned effect. A pin does not require
`runtime.complexity.scoring` to be enabled: it names a model directly, so it
resolves the same whether or not scoring/auto-routing are switched on
elsewhere.

One exception: `cof run --no-routing` (see [Complexity
Configuration](complexity-config.md#per-run-flags-cof-run---scoring--routing--decompose--split))
beats a pin. Unlike the `routing.enabled` config switch, `--no-routing` is a
run-level "routing is off for this run, full stop" — a profile pin naming a
band is dropped before the orchestration compiles, rather than quietly
reactivating routing for the one effect it targets.

## Disabling Effects

`effects.<path>.enabled: false` switches an effect off for the run. It is not
executed, and its node is written as a skip marker mirroring `on_error: skip`:

```json
{ "value": null, "meta": { "disabled": true, "created_at": "...", "completed_at": "..." } }
```

`on_effect_start` and `on_effect_complete` still fire for that node, so
observability sees the skip.
Disabling a container (`dynamic`/`loop`/`conditional`/`reflector`) disables its
whole subtree.

The flagship use is turning agentic planning off for a single run:

```yaml
# profiles/no-planning.yml
effects:
  my_reflector:
    enabled: false
```

```bash
cof run agent.yml                          # reflector plans and executes
cof run agent.yml --profile no-planning    # reflector is skipped; the rest is unchanged
```

A conditional's `if` and a loop's `while` are conditions, not effects — they
cannot be disabled, and targeting `<name>.if` / `<name>.while` /
`<name>.condition` fails validation with an error naming the container to
disable instead. See
[Disabling Effects](orchestration-reference.md#disabling-effects) in the
orchestration reference for the full rule table and downstream (template/CEL)
behavior.

This is `effects.<path>.enabled` — unrelated to the `persistence.enabled`
switch below, which toggles the run's persistence backend.

## Persistence

A profile's `persistence:` block selects and configures the persistence
backend for the run. It feeds the same `build_persistence_backend` path the
project config uses, so the run snapshot lands in the chosen store and a
later run rehydrates from it (`runtime.persistence.loaded_from_persistence`).

```yaml
# profiles/thorough.yml
persistence:
  backend: sqlite
  path: .circuitry/thorough-runs.db   # or db_path:
```

Backends and their keys:

| `backend`    | Required            | Optional                                       | Dependency |
| ------------ | ------------------- | ---------------------------------------------- | ---------- |
| `jsonl-file` | `path`              | —                                              | stdlib     |
| `sqlite`     | `path` / `db_path`  | `table` (default `circuitry_runs`)             | stdlib     |
| `mongodb`    | `uri`               | `database` (`circuitry`), `collection` (`circuitry_runs`) | [`pymongo`](tools.md#how-to-add-a-library) |
| `postgres`   | `dsn`               | `table`, `sslmode`, `allow_insecure`           | [`psycopg[binary]`](tools.md#how-to-add-a-library) |

`jsonl-file` appends one record per run to a local file and reads the last
record for the orchestration back on load — no server required, and the log
stays greppable. It is independent of the write-only `jsonl-file` *runtime
plugin* (an event stream); both can be enabled at once.

Precedence:

```
profile persistence > project config > global config
```

An orchestration's own `runtime.persistence` is a host setting: it applies
only when the document is trusted — a file run by path, or any document once
config sets `trust_orchestration_runtime: true` — and then ranks between the
profile and config; otherwise it is ignored with a warning (see the
[orchestration reference](./orchestration-reference.md#file-structure)).

The profile block **replaces** rather than merges with a lower-priority
block — backends take disjoint keys, so a partial overlay would produce a
chimera. `runtime.effective_settings.sources.persistence` records which layer
won (`profile` / `orchestration` / `config`). There is no CLI persistence
flag today; if one is added, it wins over the profile.

`enabled` defaults to **true** for a profile-supplied block — naming a
backend in a profile is the opt-in. Set `enabled: false` to run without
persistence even when the project config configures a backend. A profile
with no `persistence:` block changes nothing: the config/orchestration
backend (or no persistence at all) applies exactly as it does today.

`--out` is a different kind of thing from the four backends above: a
one-shot dump of the final state JSON, not a queryable store — it has no
`load_latest_state` and never feeds `build_persistence_backend`, so it does
not belong inside this block as a fifth backend. It is still profile-selectable,
just as a separate top-level `out:` key (see [Precedence](#precedence)) rather
than a `persistence.backend` value. It is orthogonal and combinable with
persistence: it writes the final state to the given file regardless of which
backend (if any) persisted the snapshot, and regardless of whether `out:` came
from the profile or the flag.

Credential-bearing values (a Mongo URI's `user:pass@`, `password`-style keys)
are redacted everywhere state is serialized: `runtime.persistence`,
`runtime.effective_settings.runtime`, and
`runtime.effective_settings.profile.content`. The un-redacted value only
reaches the driver. Prefer pointing at env-var-supplied credentials over
writing them into a profile file — see [`docs/threat-model.md`](threat-model.md).

A backend that can't be reached fails the run with the same actionable error
the runtime-config path produces (`Failed to load persisted state: MongoDB
state load failed for orchestration ...`), and records
`runtime.persistence.status = "load_failed"` / `"save_failed"`.

When persistence hydrates state from a previous run, profile `inputs` remain
the lowest layer: they fill keys the persisted `state["input"]` snapshot
doesn't carry rather than overwriting resumed values.

## Usage

```bash
cof run agent.yml --profile fast
```

Or edit one without touching the YAML: `cof tui`, then `9` for the profile
editor — the effect tree with a picker and a toggle per row, panels for the
run defaults, inputs and persistence, and save/duplicate/switch across named
profiles. See [Profiles (`9`)](tui.md#profiles-9--edit-a-named-profile).

## Runtime Metadata

When a profile is applied, run state includes:

```
runtime.effective_settings.profile.name
runtime.effective_settings.profile.content       # the full parsed profile, redacted
runtime.effective_settings.sources.model         # "profile" when the profile supplied it
runtime.effective_settings.sources.adapter       # "profile" when the profile supplied it
runtime.effective_settings.sources.out           # "cli" | "profile" | "default"
runtime.effective_settings.out                   # resolved --out path, or null
runtime.effective_settings.sources.persistence   # "profile" | "orchestration" | "config"
runtime.persistence.backend                      # selected backend + its describe() fields
runtime.persistence.loaded_from_persistence      # true when state was rehydrated
```

Credential-shaped values inside the profile are redacted the same way
`runtime.effective_settings.runtime` is (see `circuitry.cli.redaction`).

## Reproducing a Run from Its Record

The recorded `runtime.effective_settings.profile` is enough on its own to
re-run with the same profile — you don't need the original `profiles/<name>.yml`
file, which is the point: it may have changed or be gone by the time you want
to reproduce a past run.

```bash
cof run agent.yml --profile-from-state ./state.json
```

`state.json` is any state this project wrote (typically via `--out`) for a
run that used `--profile`. The command reads
`runtime.effective_settings.profile` out of it, reconstructs the profile from
that record alone, and applies it exactly as `--profile <name>` would — model/
adapter defaults, `inputs`, per-effect overrides, and `persistence`. It is
mutually exclusive with `--profile`.

**This only reproduces what the record actually kept.** A profile carrying a
secret is recorded with that value redacted (see above), so reconstruction
refuses rather than silently replaying the literal `***REDACTED***` sentinel
as if it were the real value:

```
Error: Profile 'thorough' cannot be reconstructed: its recorded content was
redacted, so replaying it would run with the literal '***REDACTED***'
sentinel instead of the original value(s). Redacted field(s):
persistence.uri. Supply the original profile file (profiles/thorough.yml)
via --profile instead, or provide these values explicitly.
```

When that happens, re-run from the original profile file (`--profile`)
instead, or supply the missing value another way (e.g. via `-e` or an
environment-backed config) — reconstruction from the record is a convenience
for the non-secret case, not a substitute for keeping the profile file
around when it carries credentials.
