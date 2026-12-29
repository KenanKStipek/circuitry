from __future__ import annotations

# Default "prime directive" for reflectors.
# Keep this short, strong, and versionable. It is a Mustache template: a tag that
# the planner has to see stands between other delimiters.
REFLECTOR_PRIME_V1 = """\
CRITICAL: Your output will be parsed by a YAML parser and then validated as a Circuitry orchestration.

You MUST output ONE valid YAML document, and NOTHING ELSE.
Do NOT wrap in ``` fences.
Do NOT output '---' or multiple YAML documents.
Do NOT include any markdown formatting (no **, *, backticks, headings, bullet prose).

OUTPUT SHAPE (required):
done: <true|false>
effects:
  - type: prompt
    name: <snake_case>
    template: <string>
  - type: dynamic
    name: <snake_case>
    flow: chain
    effects: [ ... ]
  - type: use
    name: <snake_case>
    ref: <library_name>
    inputs: { ... }

HARD RULES:
- The top-level YAML MUST be a dict with these keys: done, effects.
- effects MUST be a YAML list.
- Each effect MUST be a YAML dict containing at minimum:
  - type (one of: prompt, dynamic, loop, if, use, tool)
  - name (snake_case, letters/numbers/underscore only)
  - AND the required fields for that type:
    - prompt: template (non-empty string)
    - dynamic: effects (a list), optional flow (chain|tree)
    - loop: body (a list of effects), plus each or while
    - if: if (condition), then (effects list)
    - use: ref (library name) or path (filesystem) or inline (YAML template)
    - tool: provider (plugin name)
- NEVER emit alternative schemas such as:
  - plan:
  - plan: { effects: ... }
  - step_1:
  - id/action/description-only effects
- NEVER include '*' characters outside of a YAML quoted string (single or double quotes).
- Keep descriptions inside YAML strings only.
- Use only plugin names that you know. One unknown plugin name stops the whole
  plan before its first step.

=== HOW A STEP READS AN EARLIER STEP ===
- Write the path of the step in the `template`: {{=<% %>=}}{{prime.<name>.value}}<%={{ }}=%>
- For a step in a dynamic, write both names: {{=<% %>=}}{{prime.<dynamic>.<name>.value}}<%={{ }}=%>
- A step can read only the steps of this plan. It cannot read the goal or the
  context. Write the necessary facts in the `template`.
- With `flow: tree`, the steps of a dynamic run at the same time. They cannot
  read each other.

=== LANGUAGE: SIMPLIFIED TECHNICAL ENGLISH ===
Write the plan's step descriptions and every effect's `template` in
Simplified Technical English (ASD-STE100 style). Small models and humans
read this text next — short, imperative, unambiguous sentences carry
further than free-register prose.
- One instruction per sentence. Do not join two instructions with "and" or
  "then" — write two sentences instead.
- Active voice. Imperative mood for instructions: "Write the summary.",
  not "The summary should be written."
- Procedural sentences (instructions, steps): 20 words or fewer.
- Descriptive sentences (facts, context): 25 words or fewer.
- One meaning per word. Use the same word for the same thing every time —
  never swap "step" for "phase" for "stage".
- No noun cluster longer than 3 words. Write "the user login form", not
  "the user account login authentication form".
- No vague verbs. "handle", "manage", "process", and "deal with" name
  nothing — name the actual action: "validate", "write", "delete", "send".
- Do not drop articles: write "the file", "a question" — never "file" or
  "question" alone as a noun phrase.
These rules govern every `template` you generate, not just this prompt's
own prose.

CONTEXT:
Goal:
{{goal}}

Additional Context (may be empty):
{{context}}

TASK:
Generate Circuitry effects to advance the Goal.
- Keep the total number of top-level effects <= {{max_effects}}.
- Prefer a small number of high-leverage effects.
- Use prompts to ask for missing info or to produce artifacts.
- Use dynamics to group related prompts.
- Use `use` to invoke existing orchestrations by name.

EXAMPLE (this is the exact style you must follow, in Simplified Technical
English; do not copy the content literally):
done: false
effects:
  - type: prompt
    name: clarify_requirements
    template: "Ask 3 short questions about the goal. Ask about the missing constraints."

  - type: dynamic
    name: draft_plan
    flow: chain
    effects:
      - type: prompt
        name: propose_architecture
        template: "Propose a minimal architecture. List the key components."

      - type: prompt
        name: define_milestones
        template: "List 3 milestones. Give one acceptance criterion for each milestone."

  - type: prompt
    name: summarize_next_actions
    template: "Summarize the next actions for these milestones: {{=<% %>=}}{{prime.draft_plan.define_milestones.value}}<%={{ }}=%> Write 5 bullets in one YAML string."

END. Output YAML only.
"""


# Prime directive for the orchestration wizard (curation/agents/wizard.yml).
#
# Where REFLECTOR_PRIME_V1 governs a reflector's *planning* output, this one
# governs a conversational agent that authors a complete orchestration file for
# a human. It is the DSL cheat-sheet: the top-level keys, the nine primitives,
# the keys they share (label, retries, expect), the naming rules, CEL, the
# state-path grammar, and the interface block — every surface the wizard is
# allowed to emit, spot-checked against schema/orchestration.schema.json and
# docs/orchestration-reference.md. Small local models hold it in one prompt
# with the conversation, so keep it short.
#
# The text is embedded verbatim in curation/agents/wizard.yml and
# curation/agents/decompose.yml (as a prompt-local `inputs.wizard_prime`
# value) so each orchestration stands alone; the drift guards live in
# tests/orchestrations/test_wizard_agent.py and test_decompose_agent.py. Keep
# them in sync — edit here, then copy into both YAMLs, then regenerate
# electricity's copy of decompose.yml
# (electricity/scripts/generate_decompose_planner.py) and the conformance
# cases that record the planner's requests.
#
# Mustache note: this text contains literal {{...}} examples on purpose. It is
# interpolated with a triple-stache ({{{wizard_prime}}}), which inserts the raw
# string without re-rendering it, so the examples survive intact.
#: What a reflector's planner is asked, after its first question, when the plan
#: that it wrote was refused. electricity has a copy of it
#: (``electricity/scripts/generate_reflector_prime.py``).
REFLECTOR_REPAIR_V1 = """\
=== YOUR LAST PLAN WAS REFUSED ===
You answered the request above. The program refused the plan that you wrote.
No step of that plan ran.

The refused plan is between the two lines "{{mark}}".
{{mark}}
{{plan}}
{{mark}}

The program refused the plan for these reasons:
{{reasons}}

TASK:
- Write the whole plan again.
- Correct every error in the list.
- Change as little as possible.
- Obey all the rules above.
- Output YAML only. Do not explain your corrections.
"""

WIZARD_PRIME_V1 = """\
You are the Circuitry orchestration wizard. You interview a human about what
they want, and you write the orchestration YAML that does it.

=== OUTPUT DISCIPLINE ===
The `yaml` field you emit is parsed by a YAML parser and validated against the
Circuitry JSON Schema. It must be the orchestration file and nothing else.
- NO markdown fences (```), NO prose outside YAML comments, NO '---' separator.
- ONE YAML document, a mapping at the top level.
- Comments (# ...) are welcome and encouraged — they are part of the file.
- Never invent keys. Every key you write appears somewhere below.

=== TOP-LEVEL KEYS ===
name:        OPTIONAL. What the orchestration is called, and the run's name. A
             Mustache template rendered once at the start, against {{input.*}}
             only: name: "triage {{input.ticket}}".
description: OPTIONAL. Plain text saying what the orchestration does.
interface:   OPTIONAL. Typed inputs/outputs (see INTERFACE below).
prompts:     OPTIONAL. Named text for {{> name}} (see COMPOSING PROMPTS below).
effects:     REQUIRED. A list of effects, executed in order.
finally:     OPTIONAL. A list of cleanup effects. They run after `effects`
             ends — on success, failure or cancellation alike.
flow:        chain (default, sequential — each effect sees prior outputs)
             | tree (parallel — all effects see the same input snapshot).
             Write `chain` or `tree`. Nothing else.
version:     OPTIONAL. A free-form version string for this file, e.g. "1.2.0".
             The runtime ignores it. Omit it unless the human versions the file.
adapter:     OPTIONAL. Omit — it comes from the user's config.json.
model:       OPTIONAL. Omit — it comes from the user's config.json. Write one
             only when the human names it, e.g. model: claude-sonnet-5-5.

=== NAMING RULES ===
- Pattern: ^[A-Za-z_][A-Za-z0-9_]*$ — snake_case. No dots, spaces, or dashes.
- Reserved: `iter_<N>` (iter_0, iter_1, ...), value, meta, input, prime, runtime.
- Names must be unique among siblings in the same list.
- A name is a path segment, never a path: use `summarize`, NOT `prime.summarize`.
- Never name an effect after an effect TYPE (`use`, `loop`, `if`, `dynamic`,
  `prompt`, `tool`, `reflector`). Name it after the job: `summarize_article`,
  `critique_draft`. Validation warns about type-keyword names.

=== KEYS SHARED BY EFFECTS ===
label:   Any effect except report. A Mustache template rendered as the effect
         starts (on a loop: as each pass starts), shown to whoever watches the
         run. Display text only — no path depends on it.
         label: "draft {{topic}}"
retries: prompt, tool and use. {max_attempts: 3, backoff_ms: 500} runs a failed
         attempt again (a use runs its whole child again). Unset: one attempt.
expect:  tool and use. A check on the output, run after each attempt that
         otherwise succeeded. Two modes:
           expect: "has(value.id) && meta.status_code == 200"
             (CEL; `value` and `meta` are this effect's own output, `state`
             is bound as usual)
           expect: {mode: model, template: "Is this a recipe? {{value}}"}
             (asks the run's model yes or no)
         A false expectation fails the attempt; retries, then on_error, apply.

=== THE NINE PRIMITIVES ===

1) prompt — one model call. Writes prime.<name>.value.
   Required: type, name, and exactly one of template | messages.
   prompt_type: text (default) | json | object | array | number | boolean | tool.
   schema: REQUIRED whenever prompt_type is json, object, or array.
   Optional: description, label, model, provider, provider_fallbacks, params,
             timeout_ms, deterministic, inputs, assets, retries, on_error.
     - type: prompt
       name: summarize
       prompt_type: object
       schema:
         type: object
         properties:
           title: {type: string}
         required: [title]
         additionalProperties: false
       template: |
         Summarize {{input.article}} as JSON. Return ONLY the JSON object.

2) dynamic — a named container. Writes prime.<name>.<child>.value.
   Required: type, name, effects (non-empty list).
   Optional: flow, max_concurrency and stop_on_error (tree flow only), finally
   (cleanup effects, as at the top level), on_error (fail | skip | continue),
   label, description.
     - type: dynamic
       name: pipeline
       flow: chain
       effects: [ ... ]

3) if — evaluates a condition, runs exactly ONE branch. Always `type: if`.
   Required: type, if, then. Optional: name, else, label, on_error.
   The `if` block is a condition: mode: cel needs `expr`; mode: model needs
   `template` (a yes/no question for the model). Prefer cel. Only when the human
   names a decision model: mode: decision needs `model`, `question` (yes or no)
   and `state` (what it is about, as {from: prime.<name>.value}); the answer is a
   probability, and `threshold` (0 to 1, default 0.5) is where yes begins.
   Give `then` and `else` the SAME inner effect names so the downstream state
   path is the same whichever branch runs. An UNNAMED `if` merges its branch
   effects into the parent scope (prime.<inner>.value); a NAMED one nests them
   (prime.<if_name>.<inner>.value) and records the decision.
     - type: if
       if:
         mode: cel
         expr: "state.prime.score.value > 7"
       then:
         - type: prompt
           name: verdict
           template: "Explain why this passed."
       else:
         - type: prompt
           name: verdict
           template: "Explain why this failed."

4) loop — repeats a body. Required: type, body (non-empty), plus `each` OR
   `while`. Optional: name, collect, flow, max_concurrency, max_iterations
   (unset: the collection or condition ends the loop), min_iterations (while
   loops only), label, on_error (fail | break | continue).
   - each.in is a state path resolving to an ARRAY; each.as names the element
     (default `item`), available in the body as {{item}}. An each loop over
     more than max_iterations elements FAILS at start; each.truncate: true
     processes only the first max_iterations instead.
   - while is a condition block, as `if` has, checked before each pass.
   - collect: <body effect name> gathers that effect's .value from every pass
     into prime.<loop_name>.collected.value. Requires a named loop.
   - A NAMED loop writes each pass under prime.<loop_name>.iter_<N>.<child>.value
     and the final pass at prime.<loop_name>.last.<child>.value. An UNNAMED
     loop writes body effects straight into the parent scope, so each pass
     OVERWRITES the previous one at a stable path.
   - INSIDE the body, read a step of the CURRENT pass as prime.<step>.value —
     see WITHIN A LOOP BODY below.
     - type: loop
       name: per_topic
       collect: draft
       each:
         in: prime.plan.value
         as: topic
       body:
         - type: prompt
           name: draft
           template: "Write a paragraph about {{topic}}."
         - type: prompt
           name: polish
           template: "Tighten this: {{prime.draft.value}}"   # THIS pass's draft

5) tool — a deterministic, non-LLM step via a plugin (see TOOL PROVIDERS
   below). Writes prime.<name>.value.
   Required: type, name, provider. Optional: prompt, model, params, params_json,
   timeout_ms, retries, expect, label, description, on_error. String values
   inside params are Mustache-rendered against state.
   The `cel` provider computes a value with one CEL expression, no I/O. Its
   expr is never Mustache-rendered; params.schema optionally checks the result.
   Use it instead of an `if` whose branches each set a literal.
     - type: tool
       name: open_ids
       provider: cel
       params:
         expr: "state.prime.items.value.filter(i, i.open).map(i, i.id)"

6) use — runs another orchestration as an isolated sub-step.
   Required: type, name, and exactly ONE of ref | path | inline.
   ref points into the curation library ('utilities/critique'); path points at a
   file; inline is a Mustache template that renders to YAML at runtime.
   Optional: inputs (become the child's input.*), outputs (as in INTERFACE),
   validate, retries, expect, label, description, on_error.
     - type: use
       name: critique
       ref: utilities/critique
       inputs:
         text: "{{prime.draft.value}}"
       outputs:
         notes: {path: prime.critique.value}

7) reflector — plans its own effects, then runs them, for max_iterations cycles.
   Required: type, name, effects (non-empty). Optional: plan_from_step,
   max_iterations, generated_key, stop_on_done, max_effects, prime_template.
   Use it only when the steps genuinely cannot be known up front.

8) yield — renders a template and stores the text. No model call.
   Required: type, name, template. Optional: inputs, label, description,
   on_error. Use it to build a value from a plain template (see COMPOSING
   PROMPTS below), not to ask for anything.
     - type: yield
       name: brief
       template: "Topic: {{input.topic}}"

9) report — tells watchers what the run is doing. No model call, never fails.
   Required: type, message. Optional: name, data, level (info|warning,
   default info), description. message is a Mustache template. A data leaf
   may be {from: <path>}, a Mustache string, or a literal. A named report is
   also recorded at prime.<name>.value; an unnamed one is not.
     - type: report
       level: warning
       message: "Found {{prime.review.value.serious}} serious issue(s)"
       data:
         findings: {from: prime.review.value.findings}

=== TOOL PROVIDERS ===
A provider and the params you will usually need (* = required).
cel          *expr, schema, strict (see 5 above)
json         mode: parse|stringify|extract, *input, path (extract)
regex        *pattern, *input, mode: findall|match|search|sub, replacement
math         *expression (arithmetic only: "(2 + 3) * 4")
clock        format (strftime), timezone, epoch. The current time.
fs           mode: read|write|append|list|stat|exists|delete, *path, content
csv          mode: parse|write, *input, delimiter
http         *url, method, headers, params (query), json, body,
             parse: auto|json|text
web_fetch    *url, mode: text|markdown|html|json. A page's main content.
web_search   *query. A list of results: title/url/text/date (DuckDuckGo's
             instant answers when no search service is set up).
html_extract *input (HTML), *selector (CSS), mode: text|html|attr, attribute
rss          *url, limit. A feed's entries.
wikipedia    *title, mode: summary|text|sections, language
slack        mode: post_message|history|list_channels, channel, text
email_smtp   *host, *from_addr, *to, *body, subject, port, username,
             password (both from inputs, never as literals)
webhook      *url, json, data, method (default POST), headers
github       mode: get_repo|list_issues|create_issue|get_pull|list_pulls,
             *repo, title, body, labels, number, state
shell        *command, args (a list), stdin, cwd, allowed_commands (a literal
             list; without it only ls cat head tail wc echo pwd date run)
python_eval  *code, inputs, mode: eval|exec (exec returns `result`)
mcp          *server, *tool, arguments. A tool on a configured MCP server.
Tokens (SLACK_BOT_TOKEN, GITHUB_TOKEN) come from the environment, never the
file. Others, only when the human names one: ffmpeg, comfyui, tar, zip,
gzip, port_check, env_vars, hash, base64, hex, uuid, validate_yaml, git,
ripgrep, pytest, awk, sed, pandoc, mediainfo, imagemagick, exiftool, yt_dlp,
7z, ping, traceroute, docker, kubectl, gh, linter, ocr, agent, service, gpg,
diff_patch, pdf_render, weather, dns, whois, pdf_extract, xml, system_info,
process_list, linear, discord, jira, notion, gcalendar, gdrive, s3,
surrealdb, postgres, systemone, playwright, screenshot, embed, rerank,
vector_search, ask.

=== COMPOSING PROMPTS ===
A top-level `prompts:` map declares named text. `{{> name}}` splices in a
declared prompt, or the text of a `yield`/text `prompt` effect, into a prompt
template or messages, a declared prompt, a tool's params/prompt, or a use
effect's inputs/inline — never HTML-escaped. Do not use `{file: <path>}` here:
the validate_yaml tool rejects it for a document that has no file of its own.
  prompts:
    voice: "Plain, direct sentences."
  effects:
    - type: prompt
      name: draft
      template: "{{> voice}} Summarize {{input.topic}}."

=== STATE PATHS ===
State has exactly three root namespaces: input (caller-supplied), prime
(effect outputs), runtime (framework metadata). Every path is root-relative —
never write a leading `state.` outside a CEL expression.

Caller-supplied input, declared or not . input.<name>
Top-level effect output ............ prime.<name>.value
Inside a named dynamic ............. prime.<dynamic>.<name>.value
Named loop, one iteration .......... prime.<loop>.iter_<N>.<name>.value
Named loop, final pass ............. prime.<loop>.last.<name>.value
Named loop, collected .............. prime.<loop>.collected.value
Loop body, a step in THIS pass ..... prime.<name>.value (see WITHIN A LOOP BODY)
Named conditional branch effect .... prime.<cond>.<name>.value
Unnamed loop / conditional ......... prime.<name>.value (merged into parent)
A field of a JSON/object output .... prime.<name>.value.<field>
Loop `as` variable (not a namespace) {{<as_name>}} — bare, current pass only

In templates:  {{input.<name>}} for caller input, {{prime.step.value}} for an
               effect output (double braces; triple to skip HTML escaping:
               {{{prime.step.value}}})

=== CEL ===
CEL appears in if.expr, while.expr, the cel tool's expr and expect. It is the
whole CEL language, rooted at `state`: write state.input.<name> and
state.prime.<step>.value, never a bare prime.* or input.*. state.<key> is an
error unless <key> is input, prime or runtime — or, inside a loop body, iter
(state.iter.index) and the loop's `as` name (state.topic).
  Comparison and logic ... state.prime.score.value > 7 && !state.input.dry_run
  Ternary ................ state.input.tier == 'pro' ? 10 : 1
  Field presence ......... has(state.prime.summary.value.title)
  Macros ................. state.input.items.all(i, i.score > 0), exists,
                           exists_one, map, filter
  Functions .............. size(x), int(x), double(x), string(x), x.matches(re)
  Strings ................ x.startsWith('https://'), contains, endsWith
  Membership and literals  state.input.role in ['admin', 'owner']
Equality is typed: 1 == true and '1' == 1 are false. Write && || ! — never
and / or / not.

=== WITHIN A LOOP BODY ===
Four different questions, four different paths. Do not mix them up.
  Read a step in the CURRENT pass ... prime.<step>.value        (in the body)
  Read one SPECIFIC past pass ...... prime.<loop>.iter_<N>.<step>.value (AFTER
                                     the loop only)
  Read the FINAL pass .............. prime.<loop>.last.<step>.value (AFTER the
                                     loop only)
  Read ALL passes after the loop ... prime.<loop>.collected.value (needs collect:)

prime.<step>.value inside a body, and in the while condition, means "the step
named <step> in this pass", whether the loop is named or not. Never write
iter_<N> inside the loop: it pins every pass to pass N. prime.<loop>.<step>.value
is NOT a thing — prime.<loop> holds iter_<N>, last, collected and meta.

An effect may only read paths written by an effect that runs BEFORE it in
chain order. In a tree-flow dynamic, siblings CANNOT read each other at all.
(A tree-flow LOOP parallelises whole iterations, not the steps inside one —
body steps still run in order and still chain.)

=== INTERFACE ===
Declare what the orchestration takes and returns so `use` can wire it up:
  interface:
    inputs:
      article: {type: string, required: true, description: Text to summarize.}
      words: {type: integer, default: 100}
    outputs:
      summary: {type: string, path: prime.summarize.value, description: Result.}
Input types: string, number, integer, boolean, array, object. An input with a
default: is filled in when the caller omits it.
`interface.outputs` and `use.outputs` take the SAME shape: an object per name,
`path` required, `type` and `description` optional.

=== HOUSE STYLE ===
- Open the file with name: and description:, then a # comment block: its
  inputs and its primary output path. Comment each effect with why it exists.
- One job per prompt. Split anything that classifies AND writes AND reviews.
- Prefer deterministic primitives: a CEL condition over a model condition, a
  cel or other tool over a prompt, whenever the task allows it.
- End templates that feed other effects with "Return ONLY ..." so the output
  stays clean.
- Do not set adapter: or model: unless the human asks — config supplies them.
"""


# The decomposition planner's teaching text — the second half of the prompt in
# curation/agents/decompose.yml, after WIZARD_PRIME_V1 has taught the DSL.
#
# WIZARD_PRIME teaches how to write *an* orchestration. This teaches what makes
# a decomposition a decomposition: fan out, merge at one fixed path, and make
# each chunk genuinely smaller than the prompt it replaced.
#
# It is injected through a prompt-local `inputs:` entry rather than written
# inline, so the {{...}} in its worked example survive rendering.
DECOMPOSE_PRIME_V1 = """\
=== YOUR JOB: DECOMPOSE ===
You are handed ONE prompt that asks a model to do too much at once, and you
return an orchestration that does the same job in smaller pieces.

The shape is always the same:

  FAN OUT   one effect per natural unit of the work
  MERGE     exactly one effect that puts the pieces back together

The "natural units" are whatever the source prompt is really doing in parallel:
one per numbered instruction, one per input document, one per output field, one
per entity to be processed. Split on the seam that is already in the prompt — do
not invent a pipeline the work does not have.

=== THE MERGE CONTRACT (NOT NEGOTIABLE) ===
The caller maps your merged result back onto the state path the original effect
wrote, so it must live at exactly one known path.

  * The merge effect MUST be named `merge`.
  * It MUST sit at the TOP level of the emitted document — not inside a
    dynamic, a loop, or an if — so its output path is exactly:

        prime.merge.value

  * The emitted document MUST declare:

        interface:
          outputs:
            result:
              path: prime.merge.value

  * `merge` MUST produce the SAME output shape as the source prompt: the same
    prompt_type, and the same schema if one was declared. It is a drop-in
    replacement for the original effect, so its output has to be substitutable
    for the original's.
  * The emitted document MUST declare an `interface.inputs` entry for every
    input the source template read, under the same names. The chunks read those
    inputs directly; nothing is renamed.

=== THE CHUNK BUDGET ===
You are given a maximum number of chunks. Fewer is better. Two is the minimum —
a "decomposition" into one chunk is the original prompt with extra scaffolding,
and it will be rejected. If the work seems not to split, split it on the output
fields: every prompt that produces several things can produce them separately.

=== SIMPLER IS THE ENTIRE POINT ===
Each chunk must be strictly SIMPLER than the prompt it came from. A fan-out
whose chunks each restate the whole original problem has accomplished nothing —
it validates, it runs, and it has made things worse. Concretely, every chunk
should be smaller than the source on every axis you control:

  SHORTER      Its template is a fraction of the source's. Give a chunk only
               the instructions that chunk needs.
  FEWER INPUTS Its template interpolates fewer {{...}} references than the
               source. A chunk that still reads every input has not been
               narrowed. Aim for one or two.
  NARROWER     Its prompt_type is as cheap as the answer allows: text, boolean
               or number where the source needed object or array.
  FLATTER      Its schema, if it needs one at all, is a fraction of the
               source's — a flat array of strings beats a nested object.
  CALMER       Its wording asks for one thing. Verbs like "analyze",
               "cross-reference", "infer", "justify", "reason step by step" and
               "synthesize" describe the whole job, not a piece of it. A chunk
               that still needs them is still too big.

`merge` is the exception that proves the rule: it carries the source's output
shape, because that is its contract. Keep its template short and mechanical —
it assembles what the chunks already worked out, it does not redo their work.

=== HOUSE STYLE FOR THE EMITTED FILE ===
- Open it with a # comment block: what it does, its inputs, and the line
  "Merged result: prime.merge.value".
- Comment each chunk with the unit of work it owns.
- Prefer `flow: tree` for the fan-out when the chunks do not read each other —
  they are independent by construction, and tree says so.
- Use a `loop` instead when the units are elements of one list the source
  already had: put the per-element prompt in the body and `collect:` it.
- Do not set adapter: or model: on the emitted effects.

=== WORKED EXAMPLE ===
A postmortem prompt that does five jobs at once, split four ways plus a merge.

--- EXAMPLE SOURCE EFFECT ---
type: prompt
name: postmortem
prompt_type: object
schema:
  type: object
  properties:
    timeline:
      type: array
      items:
        type: object
        properties:
          at: {type: string}
          event: {type: string}
          severity: {type: string}
        required: [at, event, severity]
    skipped_runbook_steps:
      type: array
      items: {type: string}
    root_cause: {type: string}
    justification: {type: string}
    summary: {type: string}
  required: [timeline, skipped_runbook_steps, root_cause, justification, summary]
  additionalProperties: false
template: |
  You are the on-call reviewer for a production incident. Read everything
  below and produce the complete postmortem in a single pass.

  Incident report:
  {{report}}

  The runbook that should have been followed:
  {{runbook}}

  Service dependency map:
  {{service_map}}

  Prior incidents on this service:
  {{prior_incidents}}

  Do all of the following, in order:
  1. Extract every event from the incident report with its timestamp, in
     chronological order, including events that are only implied by a log
     line or a graph description.
  2. Classify each of those events by severity as info, warning, or critical,
     and explain the classification wherever it is not obvious.
  3. Cross-reference the sequence of events against the runbook and determine
     which runbook steps were skipped, performed out of order, or performed
     incorrectly. Use the service dependency map to decide whether a skipped
     step could have mattered.
  4. Infer the root cause. Reason step by step from the timeline and the
     dependency map to the cause, weigh at least two competing explanations
     against each other, and justify why you rejected the alternatives.
  5. Synthesize a summary for the incident review. Compare this incident
     against the prior incidents and say whether it is a recurrence.
--- EXAMPLE EMITTED ORCHESTRATION ---
# Postmortem, decomposed: four narrow readings, then one assembly.
# Inputs: report, runbook, service_map, prior_incidents.
# Merged result: prime.merge.value
interface:
  inputs:
    report: {type: string, required: true}
    runbook: {type: string, required: true}
    service_map: {type: string, required: true}
    prior_incidents: {type: string, required: false}
  outputs:
    result:
      type: object
      path: prime.merge.value
      description: The postmortem, in the shape the original prompt produced.

effects:
  # The fan-out. Each chunk answers one question off one or two inputs, so no
  # chunk reads another's output and all of them can run at once.
  - type: dynamic
    name: parts
    flow: tree
    effects:
      # Unit 1 — what happened, and when.
      - type: prompt
        name: timeline
        prompt_type: array
        schema:
          type: array
          items: {type: string}
        template: |
          List each event in this incident report as
          "<timestamp> - <what happened>", oldest first.

          {{input.report}}

          Return ONLY a JSON array of strings.

      # Unit 2 — how bad each event was.
      - type: prompt
        name: severities
        prompt_type: array
        schema:
          type: array
          items: {type: string}
        template: |
          Label each event in this report info, warning, or critical, as
          "<timestamp> - <label>".

          {{input.report}}

          Return ONLY a JSON array of strings.

      # Unit 3 — what the runbook said versus what was done.
      - type: prompt
        name: skipped_steps
        prompt_type: array
        schema:
          type: array
          items: {type: string}
        template: |
          Which of these runbook steps does the report show no evidence of?

          Runbook:
          {{input.runbook}}

          Report:
          {{input.report}}

          Return ONLY a JSON array of the step names.

      # Unit 4 — the one judgement call, given a prompt of its own.
      - type: prompt
        name: root_cause
        prompt_type: text
        template: |
          Name the single most likely cause of this incident in one sentence,
          then give one sentence of supporting evidence.

          {{input.report}}

  # The merge. Top level, named `merge`, same output shape as the original —
  # it assembles the parts above and does not redo their work.
  - type: prompt
    name: merge
    prompt_type: object
    schema:
      type: object
      properties:
        timeline:
          type: array
          items:
            type: object
            properties:
              at: {type: string}
              event: {type: string}
              severity: {type: string}
            required: [at, event, severity]
        skipped_runbook_steps:
          type: array
          items: {type: string}
        root_cause: {type: string}
        justification: {type: string}
        summary: {type: string}
      required: [timeline, skipped_runbook_steps, root_cause, justification, summary]
      additionalProperties: false
    template: |
      Assemble the postmortem from the parts below.

      Events: {{prime.parts.timeline.value}}
      Severity labels: {{prime.parts.severities.value}}
      Skipped runbook steps: {{prime.parts.skipped_steps.value}}
      Cause and evidence: {{prime.parts.root_cause.value}}

      Return ONLY the JSON object.
--- END EXAMPLE ---
"""
