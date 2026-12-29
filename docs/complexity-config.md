# Complexity Configuration — `runtime.complexity`

`runtime.complexity` is the single config surface for complexity-aware
execution: scoring each prompt effect, routing a score to a model, and
decomposing an over-complex effect into chunks.

Everything is **off by default**. A config with no `complexity` block behaves
exactly as it did before the block existed.

## Configuration reference

```json
{
  "runtime": {
    "complexity": {
      "scoring": {
        "enabled": false,
        "weights": {"prompt_size": 1.0, "state_references": 1.5},
        "keywords": {"migrate": 8, "refactor": 5}
      },
      "routing": {
        "enabled": false,
        "respect_explicit": true,
        "bands": [
          {"name": "cheap", "max": 40, "model": "small"},
          {"name": "mid", "max": 75, "model": "medium"},
          {"name": "top", "model": "large"}
        ]
      },
      "decomposition": {
        "enabled": false,
        "threshold": 80,
        "max_depth": 2,
        "max_chunks": 8,
        "on_failure": "route_up"
      },
      "splitting": {
        "enabled": false,
        "max_input_tokens": 24000,
        "models": {"llama3.1:8b": 24000, "gpt-4.1": 200000},
        "max_parts": 16,
        "max_depth": 2,
        "max_concurrency": null,
        "on_failure": "run_as_is"
      }
    }
  }
}
```

The same block in an orchestration's `runtime:` mapping, in YAML:

```yaml
runtime:
  complexity:
    scoring:
      enabled: true
    routing:
      enabled: true
      bands:
        - {name: cheap, max: 40, model: small}
        - {name: top, model: large}
```

`complexity` is one of the two `runtime:` keys every document may set (the other
is `state`); any other key in a document's `runtime:` block is a host setting,
applied only from a file you run by path and ignored with a warning otherwise —
see the
[orchestration reference](./orchestration-reference.md#file-structure).

## The four switches

| Switch | Default | Requires | What it turns on |
| --- | --- | --- | --- |
| `scoring` | `false` | — | The deterministic scorer: every prompt effect gets a complexity score and an explainable breakdown. |
| `routing` | `false` | `scoring` | Band-based model selection from the score. |
| `decomposition` | `false` | `scoring` | Splitting an effect that scores above `threshold` into chunks (the **score trigger**). |
| `splitting` | `false` | — | Splitting an effect whose rendered input exceeds a token budget into parts (the **size trigger**). See [`splitting`](#splitting) below. |

`scoring`, `routing` and `decomposition` are independent apart from one
ordering constraint: **scoring is the substrate**. Routing and decomposition
each read scores, so enabling either without `scoring.enabled: true` is a
config error naming the missing prerequisite. Routing and decomposition do
*not* require each other — score only, score + route, score + decompose, and
all three are each valid. `splitting` is keyed to a token estimate, not a
score, so it needs no scoring prerequisite at all and can be the only switch
on.

## Fields

### `scoring`

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `enabled` | boolean | `false` | Turns the scorer on. |
| `weights` | object | see below | Relative multiplier per signal. Only the signals you name are overridden; the rest keep their defaults. |
| `keywords` | object | `{}` | Keyword → weight table for deterministic string matching. Keys are free-form; values must be numbers. |

Scores are normalized into a bounded **0–100** range, so band tables and
thresholds are portable between orchestrations.

Recognised signals and their default weights:

| Signal | Default weight | Measures |
| --- | --- | --- |
| `prompt_size` | `1.0` | Token estimate of the template, or of the rendered prompt when available. |
| `state_references` | `1.5` | Distinct state references in the template. |
| `prompt_type` | `0.75` | `text` versus `array`/`json` output. |
| `output_schema` | `1.25` | Depth and breadth of a declared output schema. |
| `output_size` | `1.0` | Expected output size (schema `maxItems`, declared limits). |
| `structural_position` | `0.5` | Nesting depth, loop body, reflector-generated. |
| `keywords` | `1.0` | Contribution of the `keywords` table above. |

**These names are the only names.** They are what you configure here, what the
scorer reports, what the runtime writes under `meta.complexity.signals`, and
what the TUI's breakdown pane prints — one vocabulary end to end
(`circuitry.core.complexity.SIGNAL_NAMES` is the source, and this table is
validated against it), so a weight you set always reaches the signal it names.

An unrecognised signal name is an error rather than a silent no-op, so a typo
in `weights` cannot quietly do nothing:

```
runtime.complexity.scoring.weights: unknown signal 'structural-position'. Valid
signals: keywords, output_schema, output_size, prompt_size, prompt_type,
state_references, structural_position.
```

The error is raised at **config resolution** — before the first effect
dispatches — so a stale weight name stops the run at startup rather than
warning into a log mid-run. `cof check` says the same, for the settings of the
config and of the document, and names the file.

To see what these settings produce for a given orchestration before running it,
use [`cof score`](./score-command.md).

#### What scoring writes to state

With `scoring.enabled: true`, every prompt effect's state node gains a
`meta.complexity` entry:

```json
"prime": {
  "triage": {
    "value": "...",
    "meta": {
      "adapter": "ollama",
      "model": "llama3",
      "model_reason": "default",
      "complexity": {
        "score": 34.7,
        "max_score": 100.0,
        "mode": "rendered",
        "estimated": false,
        "weight_total": 7.0,
        "signals": {
          "prompt_size": {
            "raw": 412.0, "normalized": 0.34, "weight": 1.0,
            "contribution": 4.86, "note": "~412 tokens of rendered prompt"
          },
          "state_references": { "...": "..." }
        },
        "warnings": []
      }
    }
  }
}
```

Three properties are contractual:

- **Written before dispatch.** The entry lands in the same meta block that
  records the resolved adapter and model, before the adapter is called — so it
  is still on the node when the prompt *fails*, which is when you most want to
  know how hard the prompt was. It is likewise present on a `--dry-run` node.
- **Absent, not empty, when disabled.** With scoring off there is no
  `complexity` key at all — not `null`, not `{}`. A run with the switch off
  produces the same state tree as a build without the feature.
- **Addressable from CEL.** `signals` is keyed by signal name rather than being
  a list, so an orchestration can branch on how hard its own step was:

  ```yaml
  - type: conditional
    name: gate
    if:
      mode: cel
      expr: "state.prime.triage.meta.complexity.score > 60.0"
    then:
      - {type: prompt, name: deep_review, template: "..."}
    else:
      - {type: prompt, name: quick_pass, template: "..."}
  ```

`mode` is always `rendered` at runtime — the score measures the prompt actually
sent, interpolated state included, not the template. Per-signal `detail` (the
counted reference names, the normalization tables) is not persisted — it would
multiply the size of every prompt node to explain what each signal's `note`
already summarizes. Re-score the effect with
`circuitry.core.complexity.score()` to get it back.

### `routing`

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `enabled` | boolean | `false` | Turns band routing on. Requires `bands`. |
| `bands` | array | — | Ordered band table (below). |
| `respect_explicit` | boolean | `true` | Keeps explicit model choices (`--model`, a per-effect `model:`, a profile override) winning over the router. |

With `enabled: true`, each prompt effect's score picks a band and that band's
`model` is what dispatches — recorded on the node as `meta.model` with
`meta.model_reason: router`, and on the run as `sources["model"] == "router"`.
The substitution happens at the single place a model is resolved, so the routed
model behaves in every downstream respect like one the effect had named itself:
it is the default model for the `provider`/`provider_fallbacks` attempt chain,
it is what `--verbose` reports, and it is what a retry re-sends.

A band is `{"name": "...", "max": <number>, "model": "..."}`. `name` is an
optional label. `max` is the band's **inclusive** upper bound: a score matches
the first band whose `max` is greater than or equal to it, so a score of
exactly `40` matches a band with `max: 40`. A band with no `max` is the
**catch-all**; it is required and must be last, so every score resolves to a
model.

Band tables are validated at config resolution — never mid-run. These all fail
with a message naming the offending entry:

- an empty table, or one with no catch-all;
- a catch-all that is not the last entry;
- `max` values that are not strictly ascending (unordered or overlapping bands);
- a non-numeric `max`, a `max` outside 0–100, a missing or empty `model`, or an
  unknown key in a band object.

Bands are validated even when `routing.enabled` is `false`, so a broken table
surfaces before you flip the switch.

Model names pass through untouched: for the `cyberdiner` adapter they are tier
names and expo is the authority; for local adapters they are real model names.
The router resolves a band to a string and does not interpret it.

#### Where the router sits: model precedence

```
profile effect override (model)  >  per-effect model:  >  --model  >
profile effect override (routing pin)  >  ROUTER  >
orchestration model:  >  config default_model
```

Everything above the router is a model a human named on purpose, and the router
never overrules one. A profile's per-effect `routing:` pin (see
[Per-Effect Routing Control](profiles.md#per-effect-routing-control)) sits
just above the router itself: it beats the router's own score-based choice,
but a genuinely explicit model — this effect's own `model:`, `--model`, or a
profile's run-level `model:` — still beats the pin. Everything below the
router is a default the router exists to replace. Consequences worth stating
out loud:

- **A per-effect `model:` beats `--model`.** This predates routing: `--model`
  sets the run *default*, and an effect that names its own model has always
  opted out of the run default whatever supplied it. Use a profile's `effects:`
  block to retarget a specific effect from outside the orchestration.
- **A profile `routing:` pin does not need scoring on.** It names a band's
  model directly rather than deriving it from a score, so it resolves the
  same whether or not `scoring`/`routing.enabled` are switched on elsewhere —
  only the band table (`routing.bands`) has to exist.
- **The band is recorded even when the router defers, or an effect opts out.**
  On an effect that pins its own model, or one a profile opted out of routing,
  you still get `meta.complexity.band`, answering "what would routing have
  picked" — which is the question you ask right before removing the pin.
  `meta.model_reason` is the field that says whether the band was *applied*;
  `band` alone never implies it was.

Turning routing off restores the previous behaviour exactly: with
`routing.enabled: false` the state tree — model, `model_reason`, and every
other key — is byte-identical to a build without the feature.

`respect_explicit: false` is the opt-out, and it means what it says: the router
then decides for **every** scored prompt effect, including ones that name their
own `model:` and runs launched with `--model`. It is the knob for "this run
routes, full stop" — a cost sweep, a bulk re-run — and it is off by default
because overruling a deliberate choice is the surprising behaviour.

A band table is by itself a sufficient model configuration. If routing is on
and no `--model`, orchestration `model:`, or `default_model` is set, the
catch-all band — whose whole job is "the model for anything not otherwise
matched" — becomes the run default, so `cof run` no longer refuses with "no
model resolved". Effects that cannot be scored (and every non-prompt effect)
run on it.

#### Watching it happen: `cof run --explain-routing`

`cof score` previews scores before a run; `--explain-routing` prints them
*during* one, as each prompt effect dispatches:

```
$ cof run pipeline.yml --explain-routing
▸ prime.classify score 7.2/100 · band trivial · model llama3.2:1b · why router
▸ prime.summarize score 20.5/100 · band ordinary · model llama3.2 · why router
▸ prime.audit score 41.7/100 · band hard · model llama3.1:70b · why explicit
```

One line per prompt effect, printed the moment before it dispatches — the
same `on_effect_start` window `meta.complexity` is written in, so the line
never lags or races the call it describes. Needs
`runtime.complexity.scoring.enabled: true`; with scoring off it prints
nothing, on every effect, silently — there is no score to report and no
separate switch to check.

Each line reads straight off the node's pre-dispatch meta, with no
recomputation:

- **score** — `meta.complexity.score` / `max_score`.
- **band** — `meta.complexity.band`, present only when
  `routing.enabled: true`. It names the row of the band table the score falls
  in; with routing off the line says `routing off` in its place rather than
  guessing a name for a table that isn't configured.
- **model** — `meta.model`, the model actually about to be dispatched.
- **why** — `meta.model_reason`: `router` when the band decided, `explicit`
  when the effect names its own, in `model:` or in a `provider:
  "adapter:model"` (or a profile override does), `profile` when a profile names
  one for the `use` step that called the document, `default` when it inherits the
  run's. A band naming a different model than
  the one on the line is not a contradiction — it is the router deferring, and
  `why` says to whom.

`--quiet` and `--json` both suppress it, same as the rest of a run's prose
output. With `--tail`, it goes to stderr, and so does what `--verbose` prints.
It composes with `--verbose`: the two report different things (token
counts and timing vs. score and model choice), so nothing is printed twice.

#### Try it: one orchestration, three answers

`docs/examples/routing/` has a runnable demo — one orchestration
(`triage.yml`, three prompts of deliberately different weight, the heaviest
pinning its own `model:`) and two band tables over it. `--dry-run` is enough:
routing happens in the pre-dispatch meta block, so no model is ever called.

```bash
cof run docs/examples/routing/triage.yml --dry-run --explain-routing \
    --config docs/examples/routing/bands-frugal.json \
    -e ticket=... -e rules=... -e prior_decisions=...
```

**Deciding** — the frugal table spreads the three effects across three models:

```
▸ prime.classify score 7.2/100 · band trivial · model llama3.2:1b · why router
▸ prime.summarize score 20.5/100 · band ordinary · model llama3.2 · why router
▸ prime.audit score 41.7/100 · band hard · model llama3.1:70b · why explicit
```

Swap in `bands-generous.json` and the same three scores land differently —
`classify` moves up to `ordinary`, `summarize` to `hard`. Same orchestration,
same scores, different policy: that is the whole point of the table being
config rather than code.

**Deferring** — `prime.audit` already shows one half of it above: `why
explicit`, dispatching its own `llama3.1:70b` while still reporting the `hard`
band it scored into. Add `--model llama3.2` for the other half, and every
effect that was routing falls back to the flag:

```
▸ prime.classify score 7.2/100 · band trivial · model llama3.2 · why default
▸ prime.summarize score 20.5/100 · band ordinary · model llama3.2 · why default
▸ prime.audit score 41.7/100 · band hard · model llama3.1:70b · why explicit
```

The bands are still computed and still reported — you can see exactly what you
overrode — but nothing routes.

**Disabled** — drop `--config` and there is no complexity block at all: no
scores, no bands, no lines, and `meta.model_reason` back to
`explicit`/`default` on every node.

**Per-effect override, from a profile** — `docs/examples/routing/profiles/
pin-and-opt-out.yml` pins `summarize` to the top `hard` band and opts
`classify` out of routing entirely, without touching `triage.yml` or either
band table (see [Per-Effect Routing Control](profiles.md#per-effect-routing-control)):

```bash
cof run docs/examples/routing/triage.yml --dry-run --explain-routing \
    --config docs/examples/routing/bands-frugal.json \
    --profile pin-and-opt-out \
    -e ticket=... -e rules=... -e prior_decisions=...
```

```
▸ prime.classify score 7.3/100 · band trivial · model llama3.2 · why default
▸ prime.summarize score 20.6/100 · band hard · model llama3.1:8b · why router
▸ prime.audit score 42.0/100 · band hard · model llama3.1:70b · why explicit
```

`classify` still scores into `trivial`, but the opt-out means routing never
substitutes that band's model — it dispatches on the orchestration's own
default (`why default`), not `why router`. `summarize` scores into `ordinary`
on this table (see the plain `bands-frugal.json` run above) but the pin sends
it to `hard` instead — the band shown is the one that actually applied, not
the one the score alone would have picked. `audit` is unaffected either way:
its own `model:` already outranks a pin the same way it outranks the router.

### `decomposition`

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `enabled` | boolean | `false` | Turns decomposition on. |
| `threshold` | number | `80` | Score above which an effect is decomposed. Must be within 0–100. |
| `max_depth` | integer | `2` | Recursion ceiling for nested decomposition. `0` or greater. |
| `max_chunks` | integer | `8` | Maximum chunks a plan may produce. `1` or greater. |
| `on_failure` | string | `route_up` | `route_up` runs the original prompt on a more capable model; `fail` propagates the error. |

#### What a decomposition actually does

When a prompt effect's recorded score **strictly exceeds** `threshold` (a score
equal to the threshold does not trigger), the runtime replaces the single model
call with three bounded steps:

1. **Plan.** The bundled planner (`agents/decompose`, see
   [the shared library](shared-library.md)) runs in an isolated store, handed
   the effect's raw template, a listing of the context keys it could read, its
   output shape, and `max_chunks`. A plan with an error or a warning, or one
   that is over the budget, is repaired: up to three more calls of the model.
   The planner run itself has decomposition
   switched off — its own planning prompt would otherwise trigger the feature
   it implements. It runs three tools of its own, `cel`, `json` and
   `validate_yaml`, so a config with an `enabled_tools` allowlist must list
   all three. Without them the planner fails: a "Decomposition planner
   failed" warning is logged, `meta.decomposition.reason` is
   `planner_failed`, and `on_failure` applies (the default, `route_up`, runs
   the original prompt instead).
2. **Validate.** The emitted YAML must parse, pass the orchestration schema,
   keep the fan-out within `[2, max_chunks]`, and contain a top-level effect
   that actually writes the planner-reported `result_path`
   (`prime.merge.value`). An invalid plan never runs.
3. **Execute and write back.** The emitted orchestration runs as a
   state-isolated child seeded with a *copy* of the effect's render context —
   same inline-identity cycle guard as a `use` child, same namespaced
   observability (child effects announce under the decomposing effect's node
   via `on_effect_start`/`on_effect_complete` and `cof run --events <file>`;
   `--live-state` shows a still-running chunk the same way it shows a running
   chain leaf, within the mirror's usual coalescing interval, even though the
   chunk runs in its own isolated store until it merges back). The value at `result_path` is
   written at the **original effect's own path**, so a downstream
   `{{prime.<name>.value}}` reference resolves unchanged and nothing else in
   the orchestration knows the substitution happened.

The attempt is recorded at `meta.decomposition` on the effect node —
`{decomposed, trigger: "score", outcome, reason, score, threshold, depth,
max_depth, plan, chunk_count, yaml, result_path, fallback_model, error}` —
whether it decomposed, routed up, ran as-is, or failed. Like `meta.complexity`,
the key is absent entirely when the feature never triggered. For a rejected plan
(`reason: invalid_plan`), `error` begins with the first three errors that the
planner's own check left, each at most 300 characters long: the name of a tool
that doesn't exist, or, if the plan isn't a valid document, why the model
couldn't be asked for a repair.

Chunks are scored too, inside the child, so an over-complex chunk decomposes
again — that is what `max_depth` bounds. At the ceiling the effect **routes
up** instead of decomposing: it runs once on the routing table's catch-all
(most capable) band model, or — with routing off — simply runs as-is, and the
depth it stopped at is recorded. The ceiling is checked before the planner
runs, so a depth-limited effect costs no extra calls.

`on_failure` governs the three real failure paths — the planner failing, an
invalid plan, and the child execution failing:

- `route_up` (the default) falls back exactly like the depth ceiling: the
  original prompt runs on the catch-all band model (or as-is with routing off),
  the failure is recorded under `meta.decomposition.reason`, and the run
  lives. A decomposition attempt can never turn a working run into a failed
  one.
- `fail` propagates like any other effect error (`meta.error` is set, the
  effect's own `on_error` applies).

Either way the child's scratch state is discarded whole on failure — nothing
partial ever lands at the original effect's path. `respect_explicit` from the
routing block covers the fallback too: an effect that pins its own `model:`
keeps it when route-up would otherwise substitute one.

#### Persisting plans to disk: `cof run --decompose-out <dir>`

`meta.decomposition.yaml` already carries the generated orchestration, but a
run that finishes and is never looked at again makes that plan effectively
unreadable. `--decompose-out <dir>` writes it out — one file per effect whose
decomposition attempt produced a document worth reading, whether that's a
planner-emitted orchestration or (see below) a rejected planner payload:

```bash
cof run pipeline.yml --decompose-out ./plans
```

```
plans/
  3f2c9e7a-...__prime.audit.yml
  3f2c9e7a-...__prime.audit.merge_step.yml
```

Each filename is `<run_id>__<effect_path>.yml` — the run's own id paired with
the effect's canonical dotted path (the same path `--explain-routing` and
`effect_observer` report), sanitized for the filesystem. Both halves are
unique within and across runs (loop iterations and nested decomposition
children get distinct paths too), so no two plans ever collide.

A written file is the planner's emitted YAML verbatim — already validated
(schema, merge contract) when the plan succeeded — headed by a comment block
naming the run, the effect, and the outcome:

```yaml
# Generated by circuitry decomposition — cof run --decompose-out
# run_id: 3f2c9e7a-...
# effect: prime.audit
# status: succeeded
# reason: none
# result_path: prime.merge.value
# chunk_count: 3
effects:
  - type: prompt
    name: chunk_a
    template: "..."
  ...
```

The header is plain YAML comments, so the file loads and runs exactly as
written — `cof run ./plans/<file>.yml` (supplying `--adapter`/`--model` if the
plan doesn't pin its own, same as any other bare orchestration file).

**Failed plans are written too.** A plan that failed validation
(`invalid_plan`) or whose child execution failed (`execution_failed`) still
produced YAML — that is the one worth reading to see what went wrong — so it
is written with `# status: failed` and an `# error:` line carrying the
recorded `meta.decomposition.error`. A planner failure (`planner_failed`)
writes too when the planner actually returned a payload that failed its own
envelope schema (e.g. a bare JSON array instead of `{say, chunks, yaml}`) —
that raw payload is the one worth reading — as
`<run_id>__<effect_path>.rejected.yml` (or `.rejected.txt` when the payload
doesn't parse as YAML/JSON), same header, `# status: failed`. Only a
genuinely empty planner failure (timeout, adapter error — nothing was ever
returned) and `max_depth` (which never calls the planner at all) have nothing
to write and are skipped.

Nothing beyond the plan itself is written: the file is the orchestration
structure the planner returned, not run state, so it carries no secrets or
context values beyond whatever templates the plan's own effects reference —
same as any other orchestration file.

Needs `runtime.complexity.decomposition.enabled: true`; a run that never
triggers decomposition (or runs without `--decompose-out`) writes nothing.
The header's own `# status:`/`# reason:` lines read the same whichever
trigger produced the plan; a size-triggered plan's header additionally reads
`# trigger: size` (a score-triggered plan's reads `# trigger: score`).

### `splitting`

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `enabled` | boolean | `false` | Turns the size trigger on for this run. Requires `max_input_tokens` or a non-empty `models` — `enabled: true` with neither is a config error. |
| `max_input_tokens` | integer | — | The budget, in estimated tokens, for a model `models` does not name. `1` or greater. |
| `models` | object | `{}` | Per-model budgets, keyed by the exact resolved model string (after routing). `1` or greater each. |
| `max_parts` | integer | `16` | Widest fan-out; more parts than this is `too_many_parts`. `2` or greater. |
| `max_depth` | integer | `2` | Recursion ceiling for the size trigger, on the same depth counter `decomposition.max_depth` shares. `0` or greater. |
| `max_concurrency` | integer or `null` | `null` | Cap on parts in flight for one split. Unset runs every part at once, still bounded by `runtime.max_concurrency` and the effect's own `group`. |
| `on_failure` | string | `run_as_is` | `run_as_is` runs the original prompt whole; `fail` propagates the error. There is no `route_up` for size — a bigger model is not a bigger context window. |

#### What the size trigger actually does

At the same dispatch seam as the score trigger — after the model is resolved
(routing included), before the attempt chain — the runtime compares the
estimated size of the input the effect is about to send (`meta.prompt_sent`,
the scorer's own estimator) against a budget:

1. the effect's own `split.budget_tokens`, when set — this splits even with
   `splitting.enabled: false`;
2. else, with `splitting.enabled: true`, `splitting.models.<resolved model>`;
3. else `splitting.max_input_tokens`.

An estimate strictly above the budget splits; `split.enabled: false` on the
effect always opts it out, overriding everything else.

Splitting is deterministic — no planner, no model call to produce a plan.
The template's largest single state reference (the one with the biggest
rendered size, after `{{> name}}` composition is expanded) is sliced into
whole units: a list into contiguous item slices, a mapping into contiguous
key groups, a string at its own structure (blank-line paragraphs, then
lines, then sentence ends, then whitespace, then a last-resort hard cut).
Parts come out balanced — `n = ceil(tokens / room)` parts, each filled to
`ceil(tokens / n)`, never over the room per part. A single unit that alone
doesn't fit the room — one list item, one mapping entry, an unbreakable run
of text — can't be split: `no_split_point`, naming it.

The runtime then generates (never asks a model for) a plan: one `loop` over
the parts, whose body is a copy of the source prompt with every tag reading
the split reference rewritten to the loop binding. It runs through the exact
same validate/execute path a score-triggered plan does — schema, allowlists,
capability ceiling, merge contract, isolated-child execution with namespaced
observability — at `depth + 1` on the same `_decomposition_depth` counter
`decomposition.max_depth` shares, so a part is scored and size-checked again
like any other prompt.

The parts merge back by the effect's own output type: `text` joins them
(`split.separator`, default a blank line); `array`, or `json` with an array
schema, concatenates them, then validates the result against the schema;
anything else needs `split.merge.template` — a reduce prompt over `parts`
(`{{#parts}}...{{/parts}}`), itself a prompt dispatch at `depth + 1`, so a
reduce whose own input is over budget splits again (a hierarchical reduce,
bounded by `max_depth`). An output type with no native rule and no
`split.merge.template` is `no_merge`, checked before anything else runs.

`meta.decomposition` carries the whole story for this trigger too —
`{decomposed, trigger: "size", estimated_tokens, budget, depth, max_depth,
merge, split: {path, kind, parts, sizes}, chunk_count, result_path, yaml,
outcome, reason, error}` — `trigger` is the one field that tells the two
triggers' records apart; a size record never has `plan`, `fallback_model` or
`threshold`. Recorded reasons: `max_depth`, `no_split_point`,
`too_many_parts`, `no_merge`, `execution_failed`, `merge_invalid`.

## Per-run flags: `cof run --scoring/--routing/--decompose/--split`

`--scoring/--no-scoring`, `--routing/--no-routing`, `--decompose/--no-decompose`
and `--split/--no-split` force one switch's `enabled` field on or off for
a single run, without touching the orchestration or config file:

```bash
cof run pipeline.yml --scoring --routing            # turn scoring and routing on
cof run pipeline.yml --no-routing                    # turn routing off, whatever config says
cof run pipeline.yml --scoring --decompose --dry-run # try decomposition without editing config
cof run pipeline.yml --split                         # turn splitting on; needs no --scoring
```

Each flag only flips its own switch — the rest of that sub-block (weights,
bands, threshold, `respect_explicit`, ...) is whatever the orchestration/config
already set, so `--routing` alone reuses an existing band table rather than
needing one restated on the command line. The scoring prerequisite still
applies: `--routing`/`--decompose` without scoring on (from `--scoring` or the
config) raise the identical `ComplexityConfigError` the config path raises —
the flag doesn't invent a way around it. `--split` has no such prerequisite:
it needs `max_input_tokens` or a non-empty `models` (from config, or an
effect's own `split.budget_tokens`), never scoring. `--split`/`--no-split`
does not opt an effect with its own `split.budget_tokens` in or out —
`--no-split` only turns off the run-wide switch; an effect's own
`budget_tokens` keeps splitting regardless, and only `split.enabled: false`
on the effect itself opts it out.

`--no-routing` also overrides a `--profile` per-effect `routing` pin (see
[Per-Effect Routing Control](profiles.md#per-effect-routing-control)): a pin
normally resolves independent of the `routing.enabled` switch, but a run-level
`--no-routing` is a deliberate "routing is off for this run, full stop" — it
beats the pin the same way it beats the config switch, rather than letting one
pinned effect quietly keep routing on. `--routing` (forcing it *on*) does not
touch pins or opt-outs either way; those still apply exactly as documented.

The TUI's Run view offers the same four switches as tri-state dropdowns
(default / on / off) in the launch form — picking "on"/"off" there is
equivalent to the matching flag; left on "— default" a launch resolves
identically to `cof run` with no flag.

## Precedence

The block rides the normal `runtime.*` precedence — **orchestration over
config** — with no separate plumbing, except for the per-run flags above,
which sit at the very top:

```
--scoring/--routing/--decompose/--split  >  orchestration runtime.complexity  >
config runtime.complexity  >  defaults
```

The runtime merge is shallow over top-level runtime keys, so an
orchestration-level `complexity` block **replaces** the config-level one
wholesale rather than merging into it. An orchestration that overrides the
block must restate every value it still wants — including sub-blocks it does
not change. (`plugins`/`adapters` are the exception: those two merge one
level deeper, key by key — see [Threat model](threat-model.md).)

`resolve_effective_settings` records the winning layer under
`sources["complexity"]`, plus `sources["complexity.scoring"]`,
`sources["complexity.routing"]`, `sources["complexity.decomposition"]` and
`sources["complexity.splitting"]` for each sub-block (`cli`, `orchestration`,
`config`, or `default`) — `cli` only when the matching flag was passed for
that run.

The *model* has its own chain, which routing joins — see [Where the router
sits](#where-the-router-sits-model-precedence). When the router wins it,
`sources["model"]` reads `router`, while `EffectiveSettings.model` keeps the
run default the router falls back to (the per-effect answers are on each node's
`meta.model`). `EffectiveSettings.model_locked` is the companion flag: `true`
when the model was pinned by `--model` or a profile's run-level `model:`, which
is what the runtime reads to know an explicit choice from an inherited default
once `sources["model"]` has been claimed by the router.

## Reading the resolved settings from code

```python
from circuitry.cli.complexity_config import resolve_complexity_settings

settings = resolve_complexity_settings(effective.runtime)
if settings.routing.enabled:
    for band in settings.routing.bands:
        ...  # band.max is None for the catch-all
```

`EffectiveSettings.complexity` carries the same object, already validated at
resolution time. Consumers read these typed dataclasses
(`ComplexitySettings`, `ScoringSettings`, `RoutingSettings`,
`DecompositionSettings`, `SplittingSettings`, `ComplexityBand`) rather than
re-parsing raw dicts.
`ComplexitySettings.as_dict()` renders the resolved block for machine-readable
output.

## Errors

Every problem in the block raises `ComplexityConfigError` — a `ConfigError`,
and therefore a `ValueError` — at config resolution, with a message naming the
full path of the offending value:

```
runtime.complexity.routing.bands must end with a catch-all band — an entry with
no 'max' — so every score resolves to a model. Drop 'max' from
runtime.complexity.routing.bands[1] or append a new entry.
```

```
runtime.complexity.decomposition.enabled is true but
runtime.complexity.scoring.enabled is false. Decomposition consumes complexity
scores, so it requires the scorer — set runtime.complexity.scoring.enabled to
true or turn decomposition off.
```

```
runtime.complexity.splitting.enabled is true but neither
runtime.complexity.splitting.max_input_tokens nor a non-empty
runtime.complexity.splitting.models is set. Splitting needs a budget to
compare the prompt's estimated size against.
```
