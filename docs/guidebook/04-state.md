# State

Every effect writes to a deterministic path derived from its name, and every later effect reads it there. That single rule is what makes interpolation — and therefore cybernetic feedback — reliable. It is worth being precise about, because the rest of the language rests on it.

The **shadow state** is a real-time graph with the same keys as the orchestration, shadowing the run. The YAML fixes the graph's shape before execution begins — every effect name is a node address — and execution fills it in. A snapshot at any instant is the run's current truth: what has completed, what it produced, which branch was taken, which pass a loop is on, which model answered and why. `--live-state` streams that graph to a file as it grows; `--out` writes the finished one.

## Three namespaces

The shadow state has exactly three root namespaces. Every path starts with one of them.

| Namespace | Holds | Written by |
| --- | --- | --- |
| `input` | What the caller supplied | CLI `-e` / `--state`, a profile's `inputs`, a parent's `use.inputs`, the REST or scheduler payload, the TUI launch form |
| `prime` | What effects produced | Every effect, at the path its name and position dictate |
| `runtime` | What the framework recorded | The runtime: `last_run`, `effective_settings`, `plugins`, `persistence`, `library_refs` |

`input` is read-only from the orchestration's point of view; `prime` is where the run happens; `runtime` is the audit trail. Every entry point wraps caller-supplied keys under `input` for you — `cof run triage.yml -e issue="parse_duration fails on 1h30m"` puts the issue text at `input.issue` — so the spelling inside the document is always `input.<name>`, whether or not the document declares the input in an [interface](10-composition.md).

## Where effects write

| Effect | Writes | Notes |
| --- | --- | --- |
| `prompt`, `tool` | `prime.<name>.value` | plus `meta` |
| `use` | `prime.<name>.value` | a dict of declared outputs — or the child's whole `prime` subtree under `prime.<name>.<child_effect>` when nothing is declared; `meta.inputs` records what the child received |
| `dynamic` | `prime.<name>.<child>…` | one segment per container |
| named `if` | `prime.<name>.<branch_effect>…` | plus the decision under `value` and `meta` |
| unnamed `if` | into the parent scope | the branch's effects write as if they were siblings of the `if` |
| named `loop` | `prime.<name>.iter_<n>.<step>…`, `…last…`, `…collected` | plus iteration count and termination reason under `value` |
| unnamed `loop` | into the parent scope | each pass overwrites the same paths |
| `reflector` | `prime.<name>.inner…`, `prime.<name>.generated.iter_<n>…` | the planning prompt and the plans it ran |

The rule beneath the table: **the path is the full path from `prime`, one segment per named container.** A `search` tool inside a `context` dynamic inside a `gather` dynamic is `prime.gather.context.search.value` from anywhere in the document.

## Two reading languages, one namespace

**Mustache**, inside any `template:` — a prompt's template, a tool's `params`, a `use` effect's `inputs`, a model-mode condition, a decision-mode one's `question`, `state` and `criteria`, an `inline` orchestration:

```
{{input.issue}}                          caller input
{{prime.kind.value}}                     a top-level effect's value
{{prime.context.search.value}}           a value inside a dynamic
{{prime.assessment.value.severity}}      a field of a structured value
{{prime.diagnoses.last.diagnose.value}}  the final pass of a loop
{{{prime.patch.value}}}                  the same read, without HTML escaping
```

A tag must be well-formed: an unclosed `{{input.issue}`, or a section closed under a different name than it opened with, is an error from `cof check`, never text sent on as written.

The attribute fallback resolves only a date/datetime's own calendar fields. Looking up a name tries the current scope, then each enclosing one in turn — a dict key, a list index, or, on a date/datetime value, one of its own `year`, `month`, `day`, `hour`, `minute`, `second`, `microsecond` fields. Every other attribute is a miss and falls through to the next scope, like any missing key: a method (`{{#title}}{{title}}{{/title}}` over the string `"Intro"` landing on `str.title`, or `{{prime.today.value.isoformat}}` on a date landing on `date.isoformat`); `int`/`float`'s own `real`/`imag`/`numerator`/`denominator`; `tzinfo`/`fold`/`min`/`max`/`resolution`; or any dunder (`__doc__`, ...).

**CEL**, inside any `expr:` — a `cel`-mode `if`, a `cel`-mode `while`. Here `state` is bound to the root, so every path gains that prefix:

```
size(state.input.labels) > 0
state.prime.kind.value != ""
state.prime.assessment.value.severity == 'high' && size(state.prime.assessment.value.components) >= 2
!('question' in state.input.labels)
```

This is real [CEL](https://github.com/google/cel-spec), evaluated by cel-python: comparisons, `&& || !`, the `?:` ternary, `has()`, the macros (`all`, `exists`, `exists_one`, `map`, `filter`), and the standard functions (`size()`, `int()`, `string()`, `matches()`, …). Equality is typed the way CEL specifies it, so `1 == true` is `false`. `cof check` parses every expression, so one that does not parse is an error before the run. `state` is the only binding; `cof run learn/cel_showcase` runs one branch per construct.

One rule is Circuitry's own. **A `state.` read that decides an expression's result, and is unset, makes that result `false`**: missing or resolving through `null` counts as unset, and the runtime logs a warning that names the path. So `state.prime.related.value != ""` is false after the related-issues lookup was skipped, and so is `state.prime.related.value == null`. The rule follows evaluation, not the raw text: `has()`, `?:`, `&&`/`||` and the `all`/`exists` macros guard a read the way CEL defines those constructs, so `has(state.prime.related.value) ? state.prime.related.value.id : 'none'` and `!has(state.prime.related.value) || state.prime.related.value.id != ''` both evaluate properly instead of collapsing to `false`. [If](07-if.md) covers `strict: true`, which makes a deciding unset read an error.

Also Circuitry's own: **CEL has exactly one bound root, `state`** (plus `value` and `meta` inside a tool/use `expect:`). Any other bare name — a state namespace spelled without `state.`, a loop binding spelled without `state.`, or anything else undeclared — is a hard error from `cof check`. CEL's own type names (`int`, `string`, `type`, …) and a macro's own bound variable, inside that macro's body, are the only other names a bare identifier may be.

## Four spellings that fail — and one that fails only at run time

The compiler enforces the namespace rule wherever it can see the path. Four shapes are hard errors from `cof check`, each with the fix spelled out in the message:

```yaml
# ✗ each.in must be rooted at input. / prime. / runtime. (or at an enclosing loop's binding)
- type: loop
  each: {in: failures, as: test}
  body:
    - type: prompt
      name: diagnose
      template: "Explain why this test fails: {{test}}"
```

```yaml
# ✗ in CEL, state.<key> must name one of the three namespaces
- type: if
  if: {mode: cel, expr: "'bug' in state.labels"}
  then:
    - type: prompt
      name: next_step
      template: "Name the first thing to check to reproduce this bug."
```

```yaml
# ✗ a declared interface input is read as {{input.<name>}}, never bare
interface:
  inputs:
    issue: {type: string, required: true}
effects:
  - type: prompt
    name: kind
    template: "Is this issue a bug, a feature or a question? Issue: {{issue}}"
```

```yaml
# ✗ 'bug' in input.labels is a bare namespace; CEL's only root is state
- type: if
  if: {mode: cel, expr: "'bug' in input.labels"}
  then:
    - type: prompt
      name: next_step
      template: "Name the first thing to check to reproduce this bug."
  else:
    - type: prompt
      name: next_step
      template: "Name the docs page that answers this issue."
```

One more shape is well-formed YAML that the compiler cannot flag. A template is free text and a missing reference is legal Mustache, so a typo inside `{{ }}` is invisible to the compiler the way a bare name inside a CEL expression no longer is:

```yaml
# ✗ at run time — state. is a CEL binding; in a template it resolves to nothing
- type: prompt
  name: kind
  template: "Is this issue a bug, a feature or a question? Issue: {{state.input.issue}}"
```

This goes green and renders "Is this issue a bug, a feature or a question? Issue: " — a question about nothing, silently. Read what the run recorded (`meta.prompt_sent`) to catch it.

## Rendering values

A `text` value interpolates as itself. A structured value is a dict or a list, and interpolating the whole thing renders it as JSON text — `{"severity": "high", "components": ["parser"]}` — which is rarely what a prompt wants. Read fields: `{{prime.assessment.value.severity}}`, `{{prime.assessment.value.components}}`. To hand a whole collection to the model, prefer iterating it with a [loop](08-loop.md), or ask the producing prompt for prose in the first place.

A node without `.value` is also a legal read and renders the whole node, `meta` included. Nearly always a mistake:

```yaml
# ✗ at run time — renders the whole node, timestamps and all; you meant .value
- type: prompt
  name: label
  template: "Name the one GitHub label for an issue of this kind: {{prime.kind}}"
```

**Escaping.** `{{…}}` HTML-escapes in exactly these places: a tool's `params` and `prompt`, `params_json`, a `use` effect's `inputs` and `inline` orchestration, and an asset's `ref`. Everywhere else — a prompt's `template` and `messages`, a `yield`'s `template`, a declared `prompts:` entry, a prompt file, the question of a model-mode `if`, `while` or `expect:`, everything a decision-mode `if` or `while` sends, a `report`'s message — it passes the value through untouched. In the escaping places, `if a < b and c:` becomes `if a &lt; b and c:`, and every double quote in a traceback becomes `&quot;`. To hand a value to a tool or a `use` child as it is, pass it with `{from: prime.draft.value}`, or triple-stache it: `{{{prime.draft.value}}}`.

## Inside a loop

Two bare bindings exist only inside a loop body: `{{<each.as>}}` (the current element of an `each` loop, `{{item}}` by default) and `{{_loop_index}}` (the zero-based pass number, in `each` and `while` loops). They reach every effect in the body however deeply it is nested — inside an `if` branch, a grouping dynamic, an inner loop.

CEL has the same two bindings, one level down: in an `if` condition inside the body, `state.<each.as>` is the current element and `state.iter.index` is the pass number. A `while` loop's own `mode: cel` condition also sees `state.iter.index`, but there it means something different: the index of the *last finished* pass — `-1` on the check before the first pass, `N - 1` once N passes have run (a pass failed under `on_error: continue` still counts) — so a condition caps the loop at N passes by writing `state.iter.index + 1 < N`, or the uncompensated `state.iter.count < N` (`0` before the first pass, `N` once N have run). They are legal only inside the loop that binds them; outside it, `state.test` is the namespace error above. An inner loop's `each.in` can also start at an outer loop's binding (`suite.tests`), and [Loop](08-loop.md) shows it.

Within the body, `{{prime.<step>.value}}` means *this pass's* `<step>`. Resolution is a scope chain: the current iteration first, then the enclosing scope, then root — so a root input or an effect that ran before the loop keeps resolving, and a body step with the same name as an outer effect shadows it for the length of the body. The five read forms for loop state — this pass, the previous pass, a fixed pass, the final pass, every pass — are the subject of [Loop](08-loop.md); they are the most-consulted table in the reference.

## The `runtime` namespace

```
runtime.last_run                    # run_id, orchestration_path, dry_run, started_at, completed_at
runtime.last_run.totals             # wall_time_s, effects_run, tokens_sent/received, cost_usd (null if unknown),
                                     #   tokens_cached_in/cache_write (absent unless some effect reported one)
runtime.effective_settings          # every resolved setting …
runtime.effective_settings.sources  # … and which layer supplied each one
runtime.plugins                     # contract version, loaded plugins, hook events
runtime.persistence                 # backend, status, loaded_from_persistence
runtime.library_refs                # every ref: a use effect resolved, with its pin
```

`runtime.effective_settings.sources` deserves a sentence of its own. For every setting — model, adapter, `out`, the complexity switches — it records `cli`, `profile`, `orchestration`, `config`, `default`, or `router`. Every model decision is auditable after the fact, from the state file alone. [Configuration](11-configuration.md) explains the layers.

A document's own `runtime:` block applies over config, and a key in it replaces config's key of the same name (`plugins`, `adapters` and `secrets` merge with it instead): all of it for a file you run by path, only `runtime.complexity` and `runtime.state` for a document that arrives through a library, a fetch or a model ([Trust](12-trust.md#what-a-document-can-set) has the rule). CEL can read `state.runtime.<key>` and a loop can iterate a `runtime.` path, though there is rarely a reason to.

## Watching it fill in

```bash
cof run triage.yml -e issue="parse_duration fails on 1h30m" --live-state ./triage.live.json
cof run triage.yml -e issue="parse_duration fails on 1h30m" --out ./triage.json --pretty
cof run triage.yml -e issue="parse_duration fails on 1h30m" --json | jq '.prime.kind'
```

`--live-state` mirrors the graph to the file while the run goes. It writes the first snapshot at once, then at most every half second, and the last write at the end of the run makes the mirror equal to the `--out` state. Each write is atomic, so a viewer pointed at the file watches the graph grow. `--out` is the finished record. `--json` (automatic when stdout is not a terminal) prints it.

A tree branch, a `use` child, and a running chain leaf are all visible in `--live-state` within its own 0.5 s mirror interval of starting — every effect republishes the graph the moment it starts. `cof run --events <file>` complements it: a JSONL stream of effect starts and ends, written the instant each one dispatches and lands — see [Watching a run](16-watching.md).

A saved shadow state holds each loop's final pass only once. In `--out`, `--json`, and the live mirror, a named loop's `last` is written as a reference to the pass it aliases, `"last": {"$ref": "iter_2"}`. Every reader that loads a state file links it back: `--state`, a persistence resume, and the TUI's Runs view. A run-time read of `{{prime.diagnoses.last.diagnose.value}}` does not change. Only a tool that reads the file directly must follow the reference: `jq '.prime.diagnoses | .[.last["$ref"]]'`.

An unquoted YAML date (`issued: 2024-01-02`) or `!!binary` value can reach state without you asking for it — a `reflector`'s own parsed plan, a tool's recorded `params_rendered`, a `use` effect's literal inputs, an `interface.inputs` default with no declared `type:`. Saved state writes it as its string form (`"2024-01-02"`, `"b'...'"`) rather than failing the write; a resumed run's already-completed node shows that string back, not the original typed value.

And when a run diverges from what you expected, `inspect_divergence_paths(state)` from the SDK walks the whole tree and returns every node with a `meta.error`, in path order — [Troubleshooting State Paths](../troubleshooting-state-paths.md) is the workflow built around it.

## Anti-patterns

**Bare keys.** `{{issue}}` for a caller input, `each: {in: failures}`, `state.labels` in CEL. The document has three namespaces; spell them. Undeclared bare template keys are tolerated for backward compatibility, but nothing in this guidebook writes one, and a declared input written bare is an error -- unless an effect in scope shares the input's own name, in which case the effect wins and the input is unreachable bare at all.

**Reading a container as if it were a leaf.** `prime.context.value` is `true` when the dynamic finished; it is not the search results. `prime.diagnoses.value` is the loop's iteration count and termination reason; it is not the collected diagnoses.

**Depending on the string form of a structure.** Ask for fields, or iterate.

**Forgetting the escaping.** One `<` in a traceback handed to a tool's `params` or a `use` input as `{{…}}`, and the step receives `&lt;`. Pass it with `{from: …}`, or triple-stache it.

## See also

- [Orchestration Reference → State Path Addressing](../orchestration-reference.md#state-path-addressing).
- [Troubleshooting Deterministic State Paths](../troubleshooting-state-paths.md).
