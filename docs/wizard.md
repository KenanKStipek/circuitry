# The Wizard — building orchestrations by talking

`curation/agents/wizard.yml` is the orchestration that writes orchestrations.
You describe what you want; it either asks you something or hands back a draft
of the target YAML. It never hands back YAML that has not been validated.

The orchestration handles **one turn**. The host owns the conversation: it keeps
the transcript and the current draft, and re-runs the orchestration per turn with
the updated state. That split is deliberate — a turn is a pure function of the
conversation so far, so a CLI, a TUI chat view, and a test harness all drive it
the same way.

```
state {goal, conversation, draft}  →  wizard.yml  →  {say, yaml, done, valid, errors, warnings}
```

## The turn contract

| Output   | State path                              | Meaning |
| -------- | --------------------------------------- | ------- |
| `say`    | `prime.turn.decide.kept.value.say`      | What to show the human this turn. |
| `yaml`   | `prime.turn.decide.check.value.yaml`    | The validated draft; `null` on a question turn. |
| `done`   | `prime.turn.decide.done.value`          | `true` only when the wizard is finished **and** the draft is valid. |
| `valid`  | `prime.turn.decide.check.value.ok`      | Whether this turn's draft validated; `null` on a question turn. |
| `errors` | `prime.turn.decide.check.value.errors`  | Validator errors, if any survived the revision loop. |
| `warnings` | `prime.turn.decide.check.value.warnings` | What the validator still warns about after the revision loop: a part of the draft will be ignored or come to nothing. The draft is valid all the same. |

Inputs are `goal` (string, required), `conversation` (array of `{role, content}`,
oldest first, empty on the first turn), and `draft` (the current YAML, or `""`).

## Driving it headlessly

```sh
cof wizard --goal "Summarize an article, then translate the summary" --out my_orch.yml
cof check my_orch.yml
```

Pass `--reply answers.txt` (one reply per line) instead of a terminal — that is
how the transcript below is reproduced — or redirect stdin; either way no TTY
is required. `--name`/`--category` set the filename and, with `--library`,
the manifest entry; `--goal` is the only thing you must supply. Run it from a
`pip install circuitry-cof` with no repository checkout anywhere and it works
the same way: the wizard is resolved from the installed package, the same way
`cof check` resolves everything else in `curation/`.

`cof wizard` is **not** [`cof gen`](guidebook/15-running.md#having-a-document-written): `gen` runs
one turn of `agents/wizard.yml` with `always_draft: true`, so it never asks a
question — it drafts, validates the draft and repairs it, and writes the draft
only when it validates; a draft that still fails prints the errors, exits 1 and
writes nothing. A warning that the repairs left is printed, and the draft is
written. `wizard` drives the same orchestration as the multi-turn
conversation this page documents, asking clarifying questions before it
drafts.

`cof wizard` repeats the turn contract above until `done`, and prints the
warnings of each draft under what the wizard says.
`circuitry.tui.wizard_host.drive_conversation` is that loop pulled out into a
function a headless host (`cof wizard`, a test) can call directly:

```python
from pathlib import Path

from circuitry.tui.wizard_host import Seed, default_runner, drive_conversation, save_to_file

seed = Seed(name="summarizer", category="recipes", goal="Summarize an article, then translate it")


def respond(turn, conversation):
    print("wizard:", turn.say)
    if conversation.done:
        return None
    return input("you: ")


conversation = drive_conversation(seed, runner=default_runner(), respond=respond)
save_to_file(conversation.draft, Path("my_orch.yml"))  # raises InvalidDraft rather than write a bad one
```

The TUI's [Chat view](./tui.md#chat-8--build-an-orchestration-by-talking-to-it)
(`cof tui`, then `8`) is the same turn-taking with a screen around it instead
of `drive_conversation`: `circuitry.tui.wizard_host` holds the transcript,
re-validates every draft, and owns the two save paths (to a file, or into the
library) for both hosts. A draft that the turn's own check rejected can't be
saved either: that check knows the libraries of the run, and finds a `ref` that
none of them has. Nothing in the loop, the validator, or the save
paths is specific to either host — a CLI, a TUI, and a test all drive the
exact same functions, so they cannot produce different artifacts from the
same input.

## Inside a turn

```
interpret → decide: ask or draft → [draft branch] validate → revise (≤3) → done gate
```

1. **interpret** — reads the transcript and reports the intent, what is still
   unknown, whether it could draft right now, and which of Circuitry's tools the
   orchestration will need, the most important first. The first eight count.
   Separate from the answer so the branch below has something concrete to weigh.
2. **decide** — a model conditional. One question, or a draft? The prompt is
   biased toward drafting: a draft the human can react to beats an interrogation.
   With the input `always_draft: true` (what `cof gen` sets) the model is not
   asked: the turn goes straight to the draft branch.
3. **Question branch** — emits the question. Its schema pins `yaml` to `null`
   and `done` to `false`, so a question turn cannot end the session.
4. **Draft branch** — looks up what those tools take, and those that an earlier
   draft already uses (`wanted`, `wanted_params`), so that the model writes their
   parameters from the tools' own tables and doesn't guess them. It emits
   `{say, yaml, done}`, then validates the YAML with the
   `validate_yaml` tool (YAML parse → the structural checks `cof check` runs →
   compiler).
5. **Revision loop** — while the draft has errors **or warnings**, feed them and
   the exact document back for repair and re-validate, with what the tools of the
   draft take. Bounded at 3 passes. The
   human never sees the drafts in between. A repair never makes things worse: the
   turn hands over the valid draft with the fewest warnings, and of equals the
   later, with what the wizard said of that one (`kept`). Only if no draft was
   valid does it hand over the last one, and its errors keep the turn from being
   `done`. Warnings don't: they are in the output `warnings`. If the call for a
   repair fails, the loop ends, and the turn says so: "The model couldn't be asked
   for a repair: …" is one of the `warnings` of a valid draft, and the first of
   the `errors` of an invalid one.
6. **Done gate** — one `cel` tool step. `done` is true only when the model
   claims completion *and* the draft handed over validated; on the question branch it
   is the constant `false`.

The turn runs two tools, `validate_yaml` and `cel`, so a config whose
`enabled_tools` allowlist is set must list both for `cof wizard`, `cof gen` and
the TUI's Chat view to run it.

Two design notes worth keeping in mind if you edit the file:

- **The revision loop is unnamed on purpose.** A named loop writes each pass to
  `prime.<loop>.iter_<N>.<effect>.value`, where the `while` condition cannot
  reach it — the loop would run to `max_iterations` every time. An unnamed loop
  merges its body into the parent scope, so each pass overwrites `check` at a
  stable path and the CEL condition observes the loop's own latest result.
- **YAML-bearing paths are interpolated with a triple-stache.** `{{x}}` HTML-
  escapes, which turns every quote in a draft into `&quot;` and guarantees a
  parse failure. `{{{x}}}` inserts the raw string.

`WIZARD_PRIME_V1` (in `circuitry/core/primes.py`) is the DSL cheat-sheet the
drafting prompts carry: the nine primitives, the naming rules, the state-path
grammar, the interface block, and the tools. It names every built-in tool with
what it is for, and says to prefer one over a `shell` command that does the same.
For about fifty tools it has the parameters that are usually needed. All that a tool
takes, for each tool that the model has named, comes from the prompt `tool_params` in
`agents/wizard.yml`, and counts more. Of what is in neither, the model is told to say
in a comment and in `say` that it isn't sure of it. Every `while` loop gets
a `max_iterations`, and so does a loop over a list whose length somebody else
decides. Where the goal has a person read, choose, approve or correct something
during the run, and before a step that can't be taken back, the draft asks with
[`ask`](plugins/ask.md). If you say that the run works by itself, it doesn't.

The wizard YAML embeds the text verbatim so the file stands alone. The list of
tools, and what each one takes, come from [the tools' own tables](tools.md), by
`scripts/generate-guidebook-appendices.py`. After a change to such a table or to the
text, run the script: it writes the list, the prompt `tool_params`, and the text into
both orchestrations that use it (`--check` says whether they are up to date). `tests/orchestrations/test_wizard_agent.py` guards the copies against
drift, and checks the prime against `orchestration.schema.json` and against the
parameters that the tools read.

## The validate_yaml tool

A general-purpose tool provider, not wizard-specific:

```yaml
- type: tool
  name: check
  provider: validate_yaml
  params:
    yaml: "{{{prime.draft.value}}}"
```

| Param          | Default | Meaning |
| -------------- | ------- | ------- |
| `yaml`         | —       | The document to validate. Empty is *invalid*, not an error. |
| `strip_fences` | `true`  | Strip markdown fences and stray `---` before parsing. |
| `compile`      | `true`  | Run the compiler too — catches duplicate names, reserved `iter_N` names, and per-type required fields the schema cannot express. |
| `max_errors`   | `20`    | Cap on reported errors, and on reported warnings, so a cascade cannot swamp the prompt it feeds. |

It writes `{ok, errors, warnings, yaml}`:

- `errors` is what [`cof check`](orchestration-reference.md#what-cof-check-and-cof-run-reject)
  calls an error about the document, in the same words. That includes a tool that
  doesn't exist, [a parameter that a tool would refuse](orchestration-reference.md#tool-params-checked),
  a `name:` that can't be read, a `group:` that no
  `concurrency_groups` defines, and a `use` with a `ref` that no library of the
  run has. `ok` is true when there is none. One is missing: an alias in the
  document's own `runtime.adapters` that names no built-in adapter.
- `warnings` is what `cof check` warns about: a path that no step writes, a key
  or a tool's parameter that is ignored, a misspelled adapter, an old spelling. They never change `ok`.
- `yaml` echoes the cleaned document that was actually validated — that is what a
  revision prompt feeds back to the model, and what the wizard hands to the host.

The settings that count are those the document would run with: the ones of the
run, and over them its own `runtime:`, with the library folders that it names. (If
the step is one of a library's document, a `ref` isn't looked for in such folders.)

The text is judged as a document of your own that you run by its path, as `cof check`
does it: it may save a file (a picture of `comfyui`, `save_to` of `http`, `path` of
`s3`) and name a [secret](orchestration-reference.md#secrets-in-http-headers-and-a-subprocess-tools-env). A `use` with `inline:` runs a text
as a limited document, which may do neither: its step fails then, before it does
anything. A `{file: ...}` is an error here, as the text has no folder to look in.

What depends on the computer is in neither: programs, keys, files, settings of the
host, and a `ref` into a library source that was never fetched.

## Demo

A scripted three-turn conversation (asserted end-to-end in
`test_scripted_conversation_converges_on_a_valid_orchestration`):

```
goal    Draft three sections about a brief, score them, and branch on the score.

wizard  How many sections should it draft, and what should happen when the
        review score is low?
you     Three sections. If the score is 7 or below, list what to fix.

wizard  Built a three-section pipeline: plan the topics, draft each in a loop,
        score the result, then branch on the score.
        (draft: 42 lines, valid=True)
        [internal: 1 revision pass, never surfaced]
you     That's it. Ship it.

wizard  Unchanged — the pipeline already covers the goal.
        (draft: 42 lines, valid=True)

wizard is done.
```

The second turn's first attempt named a loop `2_sections`, which the schema
rejects. The turn repaired it internally and surfaced only the valid version:

```yaml
# Draft a section per topic, then branch on the review score.
# Inputs: brief (string). Primary output: prime.verdict.value
effects:
  - type: prompt
    name: plan
    prompt_type: json
    schema:
      type: array
      items:
        type: string
    template: |
      List 3 section topics for: {{brief}}
      Return ONLY a JSON array of strings.
  - type: loop
    name: sections
    collect: draft
    each:
      in: prime.plan.value
      as: topic
    body:
      - type: prompt
        name: draft
        template: "Write one paragraph about {{topic}}."
  - type: prompt
    name: score
    prompt_type: number
    template: |
      Rate these sections 1-10. Return ONLY the number.

      {{prime.sections.collected.value}}
  - type: if
    if:
      mode: cel
      expr: "state.prime.score.value > 7"
    then:
      - type: prompt
        name: verdict
        template: "Explain what makes these sections strong."
    else:
      - type: prompt
        name: verdict
        template: "List what must be fixed in these sections."
```

```console
$ cof check sections.yml
Circuitry · Validate
Valid
```
