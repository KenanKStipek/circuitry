# Composition

> "Observers are men, animals, or machines able to learn about their environment and impelled to reduce their uncertainty about the events which occur in it, by dint of learning." — Gordon Pask, *An Approach to Cybernetics* (1961), p. 18

Part II closed the loop inside one document. Part III is the machine meeting the world, and the first thing it meets is *other documents*. An orchestration that does one thing well — critique a draft, extract fields, pick one of several candidates — is worth calling from other orchestrations, and calling it should be as safe as calling a function: it gets the inputs you hand it, nothing else; it hands back the outputs it declared, nothing else. That is the `use` effect, and the contract it calls through is the `interface`.

Orchestrations as organs. The curation library is the organ bank. And — the reason this chapter sits where it does — composition is the prerequisite for [decomposition](11-decomposition.md), where the runtime uses the same mechanism to run plans it wrote itself.

## `use` — the composition effect

```
Use ::= { type: 'use', name: NAME,
          ref: LIBRARY_REF ⊕ path: FILE_PATH ⊕ inline: TEMPLATE,
          validate?: BOOL,                               — default true; checks the child as cof check does
          inputs?: { NAME: value | TEMPLATE | {from: PATH} … },   — become the child's input.*
          outputs?: { NAME: OutputDecl … },              — omitted ⇒ full child namespace exposed
          allow_tools?: PLUGIN_NAME*,                    — more tools a generated inline child may use
          retries?: Retry, expect?: Expect,              — a retry runs the whole child again (chapter 5)
          resume?: 'continue' | 'restart',               — default continue (chapter 13)
          on_error?: 'fail'|'skip'|'continue',
          label?: TEMPLATE, description?: STRING }

LIBRARY_REF ::= '<category>/<name>' | '<source>:<category>/<name>'
```

A `use` runs another orchestration as an isolated sub-step. The child runs in its own store: only the mapped `inputs` pass in, only the mapped outputs come back. Exactly one of `ref`, `path`, or `inline` says which document.

```yaml
- type: use
  name: tests
  path: ./run_tests.yml             # running the tests is a job of its own: its own document
  inputs:
    repo: "{{input.repo}}"
    command: [-q, tests/]
  outputs:
    passed: {path: prime.verdict.value.result, type: boolean}
    failures: {path: prime.failures.value, type: array}
```

**`inputs`** is a map of child input name to value; string values are Mustache-rendered in the parent before they cross. Inside the child they are `input.repo` and `input.command`, indistinguishable from values a caller would have passed on the command line.

A rendered string always arrives as text, so a list interpolated with `{{{…}}}` crosses as JSON text (`["a", "b"]`), not a real array — `{{…}}` HTML-escapes it (`[&quot;a&quot;, &quot;b&quot;]`) the same as any other `use` input. To pass a value as it is — an array, an object, a number — write a reference instead of a template: `command: {from: prime.tests.value.failures}` reruns just the tests that failed. The path is rooted at `input.`, `prime.`, or `runtime.`, or at an enclosing loop's binding (`{from: test}` inside a loop over failing tests), and `cof check` rejects any other root. A reference that resolves to nothing passes `null`, and if the child's interface marks that input required, the `use` fails and names the path. A reference takes no `default` of its own — `{from: PATH, default: …}` is refused when the document loads, not silently passed through as a literal mapping. The child cannot see the parent's `prime` — there is no path from inside `run_tests.yml` to the parent's `patch`, which is the point: a child that could read its caller's state could not be reasoned about on its own.

**`outputs`** is a map of parent-side name to a path *in the child*: `{path: prime.verdict.value.result, type: boolean, description: …}`. When present, `prime.tests.value` is a flat dict of those names — `{{prime.tests.value.passed}}` downstream. (A bare string, `passed: prime.verdict.value.result`, is accepted shorthand for `{path: …}`; write the object form — it is the one the library uses and the one with somewhere to put a `type`.)

### Three ways to name the child

**`ref:`** — a library lookup, slash-delimited. `ref: utilities/critique` resolves through every configured [library source](#the-library) in precedence order and takes the first match; `ref: hub:utilities/critique` resolves in exactly the source named `hub` and never falls through. This is the form for anything in the library. Every resolved ref is recorded in `runtime.library_refs` (and on the effect as `meta.library_ref`) with its source, path, and — for a GitHub source — the commit SHA it was served from, so a later run can reproduce the identical tree with no network at all.

**`path:`** — a filesystem path: absolute, working-directory-relative, or relative to the parent orchestration's own directory. For project-local helpers that are not library entries.

**`inline:`** — a Mustache template that renders to orchestration YAML at run time. This is how an LLM-generated plan runs: a prompt writes the document, and a `use` executes it, after validating it against the full schema (`validate: true`, the default — keep it):

```yaml
- type: prompt
  name: plan_checks
  template: "Write a Circuitry orchestration YAML that reviews this patch before a maintainer does. Output YAML only.\n\n{{{prime.patch.value}}}"

- type: use
  name: run_checks
  inline: "{{{prime.plan_checks.value}}}"
  validate: true
```

Triple-stache matters here: the plan is YAML, and `{{…}}` would HTML-escape its quotes. An `inline` child is the mechanism under the [reflector](08-reflector.md) and under [decomposition](11-decomposition.md); they add the planning directive and the bookkeeping, and delegate the execution to exactly this.

A child whose `inline:` is rendered this way — its structure only exists because a prompt wrote it, not because the author did — is held to a narrower set of limits than an author-written `inline:` with only values templated in: it may use only the tool providers this document already uses itself, plus whatever this `use` effect's own literal `allow_tools:` adds, and it can never widen the shell allowlist past what the host config and this document's own `shell` effects already allow. `run_checks` above needs `allow_tools: [<provider>]` for any tool its generated plan calls that `plan_checks`'s own document doesn't otherwise use. Those same limits reach every document nested inside it too — including a further `use: path:`/`ref:` child, which no longer gets a fresh ceiling of its own just because it names a separate file. See [the orchestration reference](../orchestration-reference.md#generated-documents-and-tools) and the [threat model](../threat-model.md#11-generated-documents) for the full rule.

(A fourth field, `orchestration:`, is a deprecated hybrid of `ref` and `path`. It still parses and warns. Write `ref` or `path`.)

### Output modes

| Mode | When | What lands |
| --- | --- | --- |
| Declared outputs | the `use` has `outputs:`, **or** the child declares `interface.outputs` | `prime.<use>.value` is a flat dict of the declared names |
| Full namespace | neither | the child's entire `prime` subtree at `prime.<use>.<child_effect>.value` |

An explicit `outputs:` on the `use` wins over the child's `interface.outputs`. Full-namespace mode is convenient for a quick project-local child and wrong for a library entry: a caller that reaches into `prime.critique_step.critique.value` is coupled to the child's internal effect names, which is precisely what the interface exists to hide.

## `interface` — the contract

```
Interface ::= { inputs?:  { NAME: InputDecl … },
                outputs?: { NAME: OutputDecl … } }
InputDecl  ::= { type?: 'string'|'number'|'integer'|'boolean'|'array'|'object',
                 required?: BOOL, default?: JSON, description?: STRING }
OutputDecl ::= { path: STATE_PATH, type?: STRING, description?: STRING }
```

An orchestration declares its contract with a top-level `interface:` block — everything the child needs, named and typed, and everything it hands back, before it runs a single effect:

```yaml
# run_tests.yml
interface:
  inputs:
    repo:
      type: string
      required: true
      description: The checkout to test.
    command:
      type: array
      required: true
      description: The pytest arguments, such as [-q, tests/].
  outputs:
    passed:
      type: boolean
      path: prime.verdict.value.result
    failures:
      type: array
      path: prime.failures.value

effects:
  - type: tool
    name: test_run
    provider: pytest
    params: {cwd: "{{input.repo}}", allow_nonzero: true}
    params_json: '{"args": {{{input.command}}}}'
  - type: tool
    name: failures
    provider: regex
    params: {pattern: "^FAILED (\\S+)", input: "{{{prime.test_run.value}}}", flags: [MULTILINE]}
  - type: if                 # a named if records its decision: verdict.value.result
    name: verdict
    if: {mode: cel, expr: "state.prime.test_run.meta.exit_code == 0"}
    then: []
```

Three effects and no model call. `test_run` runs pytest with the caller's arguments (`params_json` passes the array as an array; [Tools and persistence](13-tools-and-persistence.md) explains it). `failures` pulls the failing test ids out of pytest's summary. `verdict` exists for its decision alone: a named `if` records `result`, and the interface hands it back as `passed`.

Two things happen when a `use` calls a document with an interface. **Required inputs are validated** — a caller that omits `repo` fails with *missing required input 'repo' declared in orchestration interface* before the child runs a single effect. And **outputs are auto-generated**: the caller's mapping is the child's `interface.outputs`, so callers do not repeat dot-paths, and the child can rename its internal effects without breaking anyone. The `use` in the first example could drop its `outputs:` block entirely.

The same check runs when the document is the one you ran, not someone else's `use` child: `cof run`, the SDK's `run_orchestration`, the REST trigger, MCP's `run_orchestration`, and the scheduler all enforce `interface.inputs` through the same function, with the same messages. A declared `type` is checked too — `string`, `number`, `integer`, `boolean`, `array`, `object` — and a CLI `-e` value or a `use` input rendered through Mustache (both cross as plain text) is coerced to it; an undeclared input always passes through untouched. `default:` fills in a value the caller omitted, at either level, and `cof check` checks the default against its own `type` too — a YAML/JSON default is already a typed value, so a quoted numeral (`default: "3"` for an `integer` input) is an error with a hint to unquote it, not a value to coerce the way caller-supplied text is:

```yaml
interface:
  inputs:
    repo: {type: string, required: true}
    verbose: {type: boolean, default: false}
```

The interface is also what `cof info` prints, what `cof list` shows as inputs, and what the [wizard](12-surfaces.md) reads when it composes library entries into a draft. Declare one on anything reusable-shaped.

A declared input has one spelling inside the document — `{{input.repo}}` in templates, `state.input.repo` in CEL — and the compiler holds you to it, unless an effect somewhere in scope is also named `repo`: then the effect wins (the same nearest-wins rule bare sibling references follow everywhere else), and `repo` the declared input is unreachable bare at all from there:

```yaml
# ✗ a declared input read bare is a compile error
interface:
  inputs:
    repo: {type: string, required: true}
effects:
  - type: prompt
    name: summary
    template: "Summarise the test layout of the checkout at {{repo}}."
```

## Isolation and observation

Isolated *state*, shared *observation*. The child's effects are reported to the parent run's observers — the TUI, every runtime plugin's `on_effect_start` / `on_effect_complete`, and `cof run --events <file>` — at paths namespaced under the `use` node: a child effect `test_run` inside `use: tests` announces as `prime.tests.test_run`, and a `use` inside a `use` composes the same way. A `flow: tree` loop inside the child namespaces the same way: its `--events` `dispatch` carries the loop's own absolute path under the `use` node (`prime.tests.fan` for a loop `fan` inside `use: tests`), the same path its `start`/`end` events use, never the child's own unnamespaced `prime.fan`. `--events` shows the whole tree unfolding live; `--live-state` shows a still-running child effect too, the same way it shows a running chain leaf — within the mirror's usual coalescing interval, even though the child runs in its own isolated store until it merges back. What actually lands in parent *state* is still exactly what the output mode says.

**Cycles are rejected.** The compiler walks the static `use` graph across sources — A in a folder, B in the hub cache, A again — and refuses at validation. The runtime keeps a per-execution stack of resolved paths and hashes rendered inline YAML, so a cycle that closes only at run time is caught too. Two utilities that legitimately need each other are a sign of a third utility they both need.

**Unfetched sources fail early.** A `ref` into a GitHub source whose cache was never populated fails at validation, naming the command that fixes it (`cof library refresh hub`) — never mid-run. A genuinely unknown ref (a typo) surfaces as the `use` effect's own error when it runs.

Errors inside the child are the child's, under its own effects' `on_error`; a child that fails as a whole fails the `use`, under the `use`'s `on_error`. Nothing partial ever lands in the `use` node's `value` — a failed child's scratch state is discarded.

The `use` node keeps a record of the call either way. `meta.inputs` is what the child actually received, `meta.orchestration_sha256` is the SHA-256 of the child's YAML plus every prompt file it references, and `meta.child_errors` lists, as `{path, error}`, every effect inside the child that failed and was skipped under its own `on_error` — so a composed call that went green still says what it lost (`null` when nothing did). To keep the child's own effects in the final state as well, set `runtime.state.record_children: true` in config. Each `use` node then holds its child's effects beside the mapped `value`, at every depth, a failed child's partial record included. That is for the audit trail: downstream effects still read the declared outputs, never the recorded child effects. It also lets `cof run --resume` continue inside an unfinished child — at its first unfinished effect, at any depth of `use`, and inside a loop pass or `if` branch that resumes — instead of running the whole child again, as long as the child's document and inputs haven't changed since (see [Resuming a Run](../orchestration-reference.md#resuming-a-run-cof-run---resume)). A retried `use` keeps each attempt's own record in `meta.attempts[].children`, not only the deciding attempt's.

## The library

`ref:` resolves through `runtime.library.sources`, an ordered list where **order is precedence**. With no configuration the list is `[{type: curation}]`: the bundled library, organised by category.

| Category | What lives there |
| --- | --- |
| `learn/` | single-primitive demonstrations, one concept per file — the first read |
| `utilities/` | composable, single-output orchestrations with interfaces: `summarize`, `critique`, `refine`, `judge`, `classify`, `decompose`, `extract` |
| `patterns/` | multi-primitive templates: `critique_refine_loop`, `parallel_then_judge`, `classify_then_route` |
| `recipes/` | full workflows: `research_brief`, `code_review`, `meeting_notes`, `comic_strip` |
| `agents/` | orchestrations that build or improve orchestrations: `wizard` (which `cof gen` also runs, one turn that always drafts), `decompose`; and `agent_loop`, a tool-using agent made of a loop, a prompt and tool effects |

`cof list` browses it; `cof info recipes/research_brief` shows an entry's interface; `cof eject recipes/research_brief` copies it into the working directory for editing; `cof run utilities/critique -e content=… -e criteria=…` runs one directly.

Two more source types extend the list. A **`folder`** source scans a directory of your own `*.yml` files — entry names are paths relative to the folder root, categories are its subdirectories, and an optional `manifest.json` adds descriptions and inputs. A **`github`** source serves a subtree of a repository from a SHA-pinned local cache; `cof library refresh <name>` is the only command that ever touches the network, so a run can never stall on a fetch or silently pick up a different version than the one you listed. This is the consumption half of a publish-by-PR shared library. A refresh also fetches every prompt file one of those orchestrations names with a `{file: <path>}` — including one whose own extension isn't `.yml`/`.yaml`, such as a `voice.md` a `template` reads — confined to the source's own `path` the same way a local document's `{file: ...}` is; only the orchestration files themselves become library entries.

```json
{
  "runtime": {
    "library": {
      "sources": [
        {"type": "curation"},
        {"type": "folder", "name": "local", "path": "./orchestrations"},
        {"type": "github", "name": "hub", "repo": "owner/name", "ref": "main", "path": "library/", "token_env": "GITHUB_TOKEN"}
      ]
    }
  }
}
```

[Library Sources](../library-sources.md) has the full field table; [Shared Library](../shared-library.md) and its companions cover the contribution workflow and the older `cof fetch` / `cof run-library` retrieval commands.

## Composing the reply

The utilities are written to chain. A draft reply to the reporter, critiqued against named criteria, refined on the critique:

```yaml
- type: prompt
  name: reply
  template: "Reply as the maintainer to whoever filed this issue. Thank them and say what happens next. Issue: {{input.issue}}"

- type: use
  name: critique_step
  ref: utilities/critique
  inputs:
    content: "{{{prime.reply.value}}}"
    criteria: "accurate, polite, brief"

- type: use
  name: refine_step
  ref: utilities/refine
  inputs:
    content: "{{{prime.reply.value}}}"
    feedback: {from: prime.critique_step.value.critique.issues, as: json}

- type: prompt
  name: comment
  template: "Format this reply as a GitHub comment in plain markdown: {{{prime.refine_step.value.refined}}}"
```

`critique` declares one output, `critique` (an object with `score`, `issues`, `strengths`), so `prime.critique_step.value.critique.issues` is the list of things to fix, and `as: json` hands it to `refine`'s string `feedback` input as JSON text; `refine` declares `refined`. Neither caller repeats a path into the child, and either utility can be reworked internally without touching this document. `patterns/critique_refine_loop` wraps the same two utilities in a `while` loop with the model judging when to stop.

## Composing the prompt text itself

The section above pipes a model's *reply* from one step to the next through `inputs:`. A separate mechanism composes *prompt text before any model runs*: a top-level `prompts:` map names reusable passages, and `{{> name}}` splices one — or a `yield`/text-`prompt` effect's own output, inserted verbatim and never re-rendered — into any prompt template, messages entry, tool param, or `use` input, any number of times in one string:

```yaml
prompts:
  voice: "Plain, direct sentences. No marketing language."

effects:
  - type: yield
    name: rules
    template: "Cite every claim. Flag anything you are not sure of."

  - type: prompt
    name: reply
    template: |
      {{> voice}}
      {{> rules}}
      Reply to the reporter about: {{input.issue}}
```

`yield` is the same idea as `prompt` with no model call — a template rendered once and stored, for building a value you want to reuse rather than ask a model for. Unlike `inputs:`, this never crosses a `use` boundary: a child document sees only its own declared prompts. See [Prompt composition](../orchestration-reference.md#prompt-composition) in the reference for the full rule, including prompt files (`{file: <path>}`) for a passage worth keeping in its own file.

**A `{{> name}}` naming a `flow: tree` sibling has no guaranteed order.** Tree children dispatch concurrently, so a reference from one to another renders empty whenever the named one has not finished yet — `cof check` warns, naming the reference and the dynamic they share:

```yaml
# ⚠ validates with a warning — draft and summary are flow: tree siblings
flow: tree
effects:
  - type: yield
    name: draft
    template: "A plain draft of the announcement."
  - type: yield
    name: summary
    template: "One line: {{> draft}}"
```

The fix is the same as any other ordering problem: move `summary` after `draft` in a `flow: chain` dynamic (the default), or reference something that already finished in an *enclosing* chain — never a sibling (or anything nested under one) inside the same tree. If that chain dynamic has a name, the reference has to become dotted too (`{{> that_dynamic.draft}}`) — a named dynamic's own children are never bare-visible, even to a sibling inside the very same dynamic; only an unnamed one leaves them reachable bare, the way they are at the document's own top level above.

## Anti-patterns

**Passing state by reaching.** A `ref` pointing at a state path, or a child template that expects `{{prime.<parent_effect>.value}}`. The only door is `inputs:`.

**Full-namespace coupling to a library entry.** Declare outputs, or rely on the child's interface.

**A `use` with prompt fields.** `template`, `schema`, `prompt_type` do not belong on a `use`. If the step is a model call, it is a `prompt`.

**Naming the effect `use`.** Name it for what the composed step does — `critique_step`, `tests`.

**Re-deriving a utility inline.** If a library entry's interface fits, call it; the entry has been tuned and its output shape is stable.

## See also

- [Orchestration Reference → `use`](../orchestration-reference.md#use) and [Outputs](../orchestration-reference.md#outputs).
- [Library Sources](../library-sources.md) · [Shared Library](../shared-library.md).
- [`patterns/parallel_then_judge`](../../src/circuitry/curation/patterns/parallel_then_judge.yml) — a tree of candidates and a `judge` utility choosing one.
- [Orchestration Reference → Prompt composition](../orchestration-reference.md#prompt-composition) (declared `prompts:`, `{{> name}}`, and `{file: <path>}`).
