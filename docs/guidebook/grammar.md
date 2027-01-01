# Grammar

Formal grammar of the Circuitry orchestration language, derived from [`src/circuitry/schema/orchestration.schema.json`](../../src/circuitry/schema/orchestration.schema.json) — the validation authority. Where this page and the schema disagree, the schema wins and this page has a bug. EBNF-style over YAML semantics: `?` optional, `+` one-or-more, `*` zero-or-more, `|` alternation, `⊕` exclusive choice (exactly one). Map keys may appear in any order.

## Terminals

```
NAME        ::= /^[A-Za-z_][A-Za-z0-9_]*$/  — never iter_<N> (reserved);
                                              'last' reserved under loops;
                                            'value'/'meta'/'input'/'prime'/
                                            'runtime' reserved everywhere
                                            (structural slots)
STRING, INT(≥0 unless noted), NUMBER, BOOL
TEMPLATE    ::= STRING with Mustache: {{input.<k>}} {{prime.<path>.value}}
                {{<loop_var>}} {{_loop_index}}
                (triple-stache {{{…}}} to skip HTML escaping; {{> name}}
                splices in a declared prompt, or the text of a Yield or a text
                Prompt)
CEL         ::= STRING in CEL (cel-python); 'state' bound to the shadow
                state's root, the only binding; inside a loop's own body also
                state.<each.as> and state.iter.index;
                an unset or null state. read that decides the result makes it
                false (unless strict).
                (has(), ?:, && / || and the list macros guard a read, as CEL
                defines them.)
                A comparison with the word null has an answer: a state. path
                that is unset is null there.
                Exception: a Tool/Use Expect's CEL binds 'value' and 'meta'
                directly (this effect's own result, not
                state.value/state.meta) plus 'state' as usual.
STATE_PATH  ::= dot-delimited path rooted at input. | prime. | runtime.
BINDING_PATH ::= dot-delimited path rooted at an enclosing loop's each.as
                 (or iter)
REF         ::= { from: STATE_PATH | BINDING_PATH }
                                          — passes the value unchanged
JSON        ::= any JSON value
JSONSCHEMA  ::= a JSON-Schema (draft-07) object
```

## Document

```
Orchestration ::= { effects: Effect+,     — required, executed in order
                    finally?: Effect+,    — cleanup, after effects win or
                                            lose; best effort on cancellation;
                                            also legal on Dynamic
                    interface?: Interface,
                    flow?: Flow,          — root topology, default chain
                    prompts?: { NAME: TemplateOrFile … },
                                          — named text for {{> name}}
                    name?: TEMPLATE,      — the run's label; input. only
                    description?: STRING,  — changes nothing about a run
                    version?: STRING,     — author's own; runtime ignores
                    adapter?: STRING, model?: STRING,
                                          — legal, discouraged: capability
                                            belongs to config/router
                    rules?: Rule*,        — what must always or never happen
                                            in a run; cof check proves it
                    runtime?: MAP,        — run settings, see rule 6 below
                    plugins?: STRING* }   — runtime plugins to load

TemplateOrFile ::= TEMPLATE
               | { file: FILE_PATH }      — read when the document loads
PromptText    ::= TemplateOrFile
               | { file: REF, within: FILE_PATH | REF }
                                          — read at dispatch, sent as is

Flow          ::= 'chain' | 'tree'
OnError       ::= 'fail' | 'skip' | 'continue'  — effects
OnErrorLoop   ::= 'fail' | 'break' | 'continue'  — loops

Interface     ::= { inputs?:  { NAME: InputDecl … },
                    outputs?: { NAME: OutputDecl … } }
InputDecl     ::= { type?: 'string'|'number'|'integer'|'boolean'
                           |'array'|'object',
                    required?: BOOL,      — default false
                    default?: JSON,       — used when the caller omits it
                    description?: STRING }
OutputDecl    ::= { path: STATE_PATH, type?: STRING, description?: STRING }
                | STATE_PATH              — shorthand for {path: …}

Rule          ::= { step: NAME | STEP_PATH,
                    ( only_after: NAME | STEP_PATH, when?: CEL
                    ⊕ at_most: INT
                    ⊕ always: true
                    ⊕ always_after: NAME | STEP_PATH ) }
STEP_PATH     ::= dot-delimited path of a step, without 'prime.' and without
                  the passes of a loop
```

`runtime` and `plugins` are not in the schema, which allows other keys at the top level: the run reads them itself. A `within` is an absolute path or `{from: input.<name>}`.

## Effect — discriminated by `type`, nine productions

```
Effect ::= Prompt | Dynamic | If | Loop | Tool | Use
         | Reflector | Yield | Report
```

### Prompt — one model call → `prime.<name>.value`

```
Prompt ::= { type: 'prompt', name: NAME,
             template: PromptText ⊕ messages: Message+,
             prompt_type?: 'text'|'json'|'object'|'array'
                           |'number'|'boolean'|'tool',  — default text
             schema: JSONSCHEMA,          — REQUIRED iff prompt_type ∈
                                            {json,object,array}
             model?: STRING, provider?: STRING, provider_fallbacks?: STRING*,
             params?: MAP, inputs?: MAP,  — inputs: prompt-local template vars
             assets?: Asset*, retries?: Retry,
             timeout_ms?: INT | {from: PATH, default?: INT},
             deterministic?: BOOL,
             group?: STRING,              — names a runtime.concurrency_groups
                                            key; leaf only
             split?: Split,        — size trigger for decomposition, see below
             on_error?: OnError, label?: TEMPLATE, description?: STRING }

Message ::= { role: 'system'|'user'|'assistant'|'tool', content: PromptText }
Asset   ::= { kind: STRING, ref: STRING }
Retry   ::= { max_attempts?: INT≥1, backoff_ms?: INT }
Split   ::= { enabled?: BOOL, budget_tokens?: INT≥1, max_parts?: INT≥2,
              separator?: STRING, merge?: { template: TEMPLATE } }
```

### Dynamic — named container → `prime.<name>.<child>.value`

```
Dynamic ::= { type: 'dynamic', name: NAME, effects: Effect+,
              finally?: Effect+,          — cleanup, after effects win or
                                            lose; best effort on cancellation;
                                            always sequential
              flow?: Flow, max_concurrency?: INT≥1,  — tree only
              stop_on_error?: BOOL, on_error?: OnError,
              resume?: 'continue' | 'restart',  — what --resume does when it
                                                  did not finish; default
                                                  continue
              labels?: MAP, label?: TEMPLATE, description?: STRING }
```

### If — one branch runs

```
If        ::= { type: 'if' | 'conditional',  — 'conditional' is a deprecated
                                               spelling
                if: Condition, then: Effect*,
                else?: Effect*, name?: NAME,  — named ⇒ nested paths +
                                                decision meta; unnamed ⇒
                                                branch effects merge into
                                                parent scope
                threshold?: NUMBER∈[0,1],  — deprecated, no effect: see If
                on_error?: OnError, labels?: MAP,
                label?: TEMPLATE, description?: STRING }

Condition ::= { mode: 'model', template: TEMPLATE }  — LLM answers yes/no
            | { mode: 'cel',   expr: CEL,  — deterministic
                strict?: BOOL }           — default false; true ⇒ a deciding
                                            unset read is an error
            | { mode: 'decision', model: STRING,  — a decision model answers
                                                    with a probability
                question: TEMPLATE, state: JSON,  — state: {from:} references
                                                    and templates, as in tool
                                                    params
                threshold?: NUMBER∈[0,1],  — default 0.5; true ⇔ probability ≥
                                             threshold
                criteria?: { "true"?: TEMPLATE, "false"?: TEMPLATE } }
```

### Loop — each xor while

```
Loop ::= { type: 'loop', body: Effect+,
           each: { in: STATE_PATH | BINDING_PATH,  — resolves to an array
                   as?: NAME,             — default 'item'
                   truncate?: BOOL }      — default false; see max_iterations
           ⊕ while: Condition,   — checked before each pass; always sequential
           name?: NAME,                   — named ⇒ iter_<N>/last/collected
                                            nodes; unnamed ⇒ body overwrites
                                            at stable paths
           collect?: NAME,                — a body step; needs a named loop
           flow?: Flow, max_concurrency?: INT≥1,  — each-loops only
           max_iterations?: INT≥1,        — no default (uncapped); each: a
                                            longer collection fails at start
                                            unless each.truncate
           min_iterations?: INT,          — while loops only
           on_error?: OnErrorLoop, labels?: MAP,
           label?: TEMPLATE, description?: STRING }  — label: names each pass
```

Read grammar (post-loop unless noted): `prime.<step>.value` (this pass, body/while only) ·
`prime.<loop>.prev.<step>.value` (previous *completed* pass, body only — chain flow; absent
on the first pass; a `flow: tree` body referencing it is a `cof check` error) ·
`prime.<loop>.iter_<N>.<step>.value` · `prime.<loop>.last.<step>.value` (last *completed* pass) ·
`prime.<loop>.collected.value`. In a saved shadow state `last` is `{"$ref": "iter_<N>"}`, linked back on load.
Termination (`prime.<loop>.value.termination.reason`): `collection_exhausted` · `condition_false` ·
`max_iterations_reached` (+ `unvisited` when truncated) · `collection_unresolved` · `condition_error` ·
`error` (+ `detail`, on both a raised pass and the each-loop bounds check).

### Tool — deterministic plugin call → `prime.<name>.value`

```
Tool ::= { type: 'tool', name: NAME, provider: PLUGIN_NAME,
           prompt?: TEMPLATE, model?: STRING,
           params?: MAP,                  — string values Mustache-rendered;
                                            wins over prompt/model
           params_json?: TEMPLATE,        — renders to a JSON object;
                                            deep-merged over params
           group?: STRING,                — names a runtime.concurrency_groups
                                            key; leaf only
           timeout_ms?: INT | {from: PATH, default?: INT},
           retries?: Retry, expect?: Expect,
           on_error?: OnError, label?: TEMPLATE, description?: STRING }

Expect ::= CEL                          — shorthand for {mode: cel, expr: CEL}
         | { mode: 'cel',   expr: CEL }   — over this effect's own value/meta,
                                            plus state
         | { mode: 'model', template: TEMPLATE }  — LLM answers yes/no, on the
                                                    run's adapter/model
```

### Use — child orchestration in isolation

```
Use ::= { type: 'use', name: NAME,
          ref: LIBRARY_REF ⊕ path: FILE_PATH ⊕ inline: TEMPLATE
                                          — inline renders to YAML at runtime
          ⊕ orchestration: STRING,        — deprecated: write ref or path
          validate?: BOOL,                — default true: check the child
          inputs?: { NAME: value|TEMPLATE|REF … },
                                          — become the child's input.*;
                                            TEMPLATE arrives as text
          outputs?: { NAME: OutputDecl … },  — omitted ⇒ full child namespace
                                               exposed
          retries?: Retry,      — a retry re-runs the whole child from scratch
          expect?: Expect,                — over this effect's own mapped
                                            value/meta, plus state
          allow_tools?: PLUGIN_NAME*,     — for a generated inline child
          resume?: 'continue' | 'restart',  — as on Dynamic
          on_error?: OnError, label?: TEMPLATE, description?: STRING }

LIBRARY_REF ::= '<category>/<name>' | '<source>:<category>/<name>'
```

### Reflector — plans its own effects

```
Reflector ::= { type: 'reflector', name: NAME, effects: Effect+,
                                          — base template per cycle
                plan_from_step?: NAME,    — default propose_steps
                max_iterations?: INT≥1,   — default 1
                generated_key?: STRING,   — default generated
                stop_on_done?: BOOL,      — default true
                max_effects?: INT≥1,      — default 8
                max_steps?: INT≥1,        — another name for max_effects
                max_repairs?: INT 0..10,  — default 3
                allow_tools?: PLUGIN_NAME*,  — more tools for the plan
                prime_template?: STRING, flow?: Flow,
                label?: TEMPLATE, description?: STRING }  — no on_error
```

### Yield — text from a template → `prime.<name>.value`

```
Yield ::= { type: 'yield', name: NAME, template: TemplateOrFile,
            inputs?: MAP,                 — this effect's own variables
            on_error?: OnError, label?: TEMPLATE, description?: STRING }
```

### Report — a message to whoever watches the run

```
Report ::= { type: 'report', message: TEMPLATE,
             name?: NAME,  — named ⇒ kept as a node's value; unnamed ⇒ no node
             data?: MAP,                  — literals, TEMPLATEs and REFs
             level?: 'info' | 'warning',  — default info
             description?: STRING }       — no on_error, no retries
```

## Static semantics (beyond shape)

1. Sibling names unique; names are path segments, never paths; never type-keywords (the validator rejects duplicates and warns on type-keyword names).
2. `each.in`, CEL paths, `use` input references, and template refs must root at a namespace — or, inside a loop, at an enclosing loop's binding (`suite.tests` for `each.in` and references, `state.test` / `state.iter.index` in CEL); a declared `interface.inputs` name is referenced only as `{{input.<name>}}` / `state.input.<name>` — anything else is a compile error. Every CEL expression must parse.
3. `schema` required ⇔ structured `prompt_type`; `template` required ⇔ `mode: model`; `expr` required ⇔ `mode: cel`; `model`, `question` and `state` required ⇔ `mode: decision`, whose keys no other mode takes.
4. `collect` must name a body step, and needs a named loop to have anywhere to write — on an unnamed loop this is a `cof check` error naming the fix (give the loop a `name`). Chain-order reads only; tree siblings can't read each other.
5. `use` cycle guard: an orchestration cannot (transitively) `use` itself.
6. A key of a document's `runtime` replaces config's key of the same name whole, `complexity` included, so a document that sets one restates all it still wants. Four merge instead: `plugins` and `adapters` key by key, `secrets` by name, and of each of the `limits` the smallest counts. A `shell` or `service` `allowed_commands` that config pins can only be narrowed. A document that is not run by path may set only `complexity`, `limits` and `state`; its other keys, and `plugins` that config doesn't list, are ignored with a warning. A `use` child's own `runtime` and `plugins` are never read.
7. `finally` is legal only on the document root and on a Dynamic effect — anywhere else is a compile error. It shares its Dynamic's own name scope with `effects` (no separate `finally` namespace), so a `finally` effect's name must not repeat one already used in `effects`. A failure inside `finally` stops the `finally` effects listed after it, the same way a failing body effect stops the rest of `effects`, and never hides the main `effects`' own failure (reported as-is, with the `finally` failure added as a second note); on an otherwise-successful run, a `finally` failure fails it too, unless that `finally` effect's own `on_error` is `skip`/`continue`.
8. A false or unreadable `expect` fails the attempt (`retries`/`on_error` apply) with `expect failed: <expr or template summary>`.
9. In a Rule, a NAME stands for every step of that name, also in `finally` and in the orchestrations that this one uses; a STEP_PATH for one. One that no step has is an error. `when` binds `value`, the last result of the `only_after` step. A rule that a run can break is an error of `cof check`, and the run doesn't start. See [Rules](../rules.md).

## Cybernetic overlay (config grammar, `runtime.complexity`)

```
Complexity ::= { scoring?:       { enabled?: BOOL, weights?: MAP,
                                   keywords?: MAP },
                 routing?:       { enabled?: BOOL, respect_explicit?: BOOL,
                                   bands?: Band+ },
                                          — ordered; final band omits max
                                          (catch-all, required)
                 decomposition?: { enabled?: BOOL, threshold?: NUMBER,
                                   max_chunks?: INT, max_depth?: INT,
                                   on_failure?: 'route_up'|'fail' },
                 splitting?:     { enabled?: BOOL, max_input_tokens?: INT≥1,
                                   models?: MAP, max_parts?: INT≥2,
                                   max_depth?: INT≥0, max_concurrency?: INT≥1,
                                   on_failure?: 'run_as_is'|'fail' } }
                                          — splitting needs no scoring
                                          prerequisite
Band       ::= { name: STRING, max?: NUMBER, model: STRING }
                                          — max inclusive; models are opaque
                                            strings
```
