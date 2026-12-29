# Composition

A document can run another document as one of its steps. At the end of this chapter you can take a long document apart, say what each part needs and what it gives back, use the library that comes with Circuitry, and keep a library of your own. The agent becomes five short documents instead of one long one.

## A document with a contract

The agent runs the tests in two places: once to see what fails, and again after each attempt at a repair. Each time there is more to it than starting `pytest`. Did they pass? Which ones failed? That is a job of its own, so give it a document of its own. Make a folder `agent` beside `triage.yml`, and put this into `agent/tests.yml`:

```yaml
interface:
  inputs:
    folder:
      type: string
      required: true
      description: Where the tests are run.
    options:
      type: array
      default: [-q, --tb=short]
      description: What pytest gets on its command line.
  outputs:
    passed:
      type: boolean
      path: prime.passed.value
    failures:
      type: array
      path: prime.failures.value
      description: The names of the tests that failed.
    report:
      type: string
      path: prime.pytest.value

effects:
  - type: tool
    name: pytest
    provider: pytest
    timeout_ms: 120000
    params:
      args: {from: input.options}
      cwd: {from: input.folder}
      allow_nonzero: true

  - type: tool
    name: passed
    provider: cel
    params:
      expr: "state.prime.pytest.meta.exit_code == 0"

  - type: tool
    name: failures
    provider: regex
    params:
      pattern: "^FAILED (\\S+)"
      flags: [MULTILINE]
      input: {from: prime.pytest.value}
```

You know the steps. New is the *interface* at the top. It says what the document takes and what it gives back, with a name and a type for each. An input can be `required`, or have a `default`. An output has a `path`: where in the document's own state the value is.

It is a document like any other, and runs alone:

```bash
cof run agent/tests.yml -e folder=durations
```

```
Run succeeded

passed
false

failures
- test_durations.py::test_hours_and_minutes
- test_durations.py::test_minutes_and_seconds

report
.FF.                                                     [100%]
...
2 failed, 2 passed in 0.04s
```

With an interface, `cof run` prints the outputs, each under its name, and not the value of the last step.

## Calling it

A `use` step runs another document:

```yaml
effects:
  - type: use
    name: tests
    path: agent/tests.yml
    inputs:
      folder: {from: input.repo}

  - type: yield
    name: note
    template: |
      {{#prime.tests.value.failures}}
      Please look at {{.}}
      {{/prime.tests.value.failures}}
      {{^prime.tests.value.failures}}
      Nothing to do.
      {{/prime.tests.value.failures}}
```

`path` says where the other document is, seen from this one. `inputs` is what it gets. As in the `params` of a tool, `{from: ...}` hands over a value as it is, and a text can have templates in it. The outputs come back as the fields of the step's value:

```yaml
prime:
  tests:
    value:
      passed: false
      failures:
        - test_durations.py::test_hours_and_minutes
        - test_durations.py::test_minutes_and_seconds
      report: ".FF. ..."
```

**Nothing else goes in or out.** The document that is called has a state of its own. It doesn't see your steps, your inputs or your shared `prompts`, only what stands under `inputs`. And you don't see its steps, only its outputs. That is the point of it. You can understand `tests.yml` without knowing who calls it, and you can rewrite its inside, as long as the interface stays the same.

What it was given is noted at `meta.inputs`. If a step in it failed and was skipped, `meta.child_errors` says which one and why, so a skipped error doesn't get lost on the way. When you want to see everything that happened inside, put this at the top of the document that you run:

```yaml
runtime:
  state:
    record_children: true
```

Then the steps of each document that was called are kept beside its value. They are for you to read, not for later steps.

**Without an interface,** you get the whole inside: every step of the other document appears under the name of the `use`. That is how `prime.look.research.answer.value` came about in chapter 9. It is fine for a quick try. But now the caller depends on the names of steps in another file, and renaming one breaks it. If you can't change that file, list the `outputs` that you need in the `use` itself, in the same form as in an interface.

A `use` can have an `on_error` and `retries`, like a tool. `retries` runs the whole document again, from its first step.

## What a document takes

The interface is checked before the first step of the document runs, whether you start it with `cof run` or another document calls it:

```bash
cof run agent/tests.yml -e foldr=durations
```

```
Run failed
Error: missing required input 'folder' declared in orchestration
interface.
```

So a misspelled input is an error, if the input is `required`. If it isn't, nobody notices: with `-e optoins=...`, the document takes its default for `options`, and the run succeeds. Inputs that aren't declared are let through without a word. And the interface says nothing about the document itself. `{{input.foldr}}` in one of its own templates is still a gap (chapter 4). Mark as `required` whatever the document can't do without.

The types are `string`, `number`, `integer`, `boolean`, `array` and `object`. What comes from the command line or out of a template is text, and is turned into the type that you have declared:

```yaml
interface:
  inputs:
    error: {type: string, required: true}
    attempts: {type: integer, default: 3}
    urgent: {type: boolean, default: false}
```

`-e error=404` arrives as the text "404", because `error` is a `string`. `-e attempts=three` stops the run: `input 'attempts' declared type 'integer' but 'three' could not be converted`.

The descriptions are for people. Somebody who wants to use your document reads its interface and needn't read the rest.

## A text for several documents

Shared texts stay in their document, as we saw. The agent has a voice (chapter 2), and so far only the title and the reply use it. The answer of `research.yml` goes to the same person, and should sound the same. So put the voice in a file, `agent/voice.md`, and let both documents name it:

```yaml
prompts:
  voice:
    file: agent/voice.md
```

That is for `triage.yml`. In `agent/research.yml`, it is `file: voice.md`, since a path to a text is seen from the document that names it. After that, `{{> voice}}` works in both.

## The library

Some jobs are the same everywhere. Circuitry comes with a library of documents for them, and you have run one already, `learn/hello`.

| Folder | What is in it |
| --- | --- |
| `learn` | one kind of step each, for a first look |
| `utilities` | small jobs to call from your own documents |
| `patterns` | several steps that work well together |
| `recipes` | whole pieces of work, such as `code_review` |
| `agents` | documents that write or run other documents |

`cof list` shows them all, and `cof info utilities/classify` one of them, with a table of its inputs. In a `use`, write `ref` and the name instead of a `path`. This one sorts an issue into kinds, and we take the chance to add a fourth kind:

```yaml
effects:
  - type: use
    name: kind
    ref: utilities/classify
    inputs:
      content: {from: input.issue}
      labels:
        - label: bug
          description: something does not work as it should
        - label: feature
          description: somebody wants something new
        - label: question
          description: somebody wants to know something
        - label: spam
          description: it has nothing to do with the program

  - type: yield
    name: note
    template: "{{prime.kind.value.label}}"
```

For "Buy cheap watches at example.com", the small model says `spam`. The other output, `confidence`, is a number from 0 to 1. The model makes it up along with the answer, so don't read much into it.

Look into `utilities` before you write a small job yourself. There are `summarize`, `extract`, `critique`, `refine`, `judge`, `classify` and `decompose`. Their prompts have been tried, and their interfaces stay. If one is nearly what you want, `cof eject utilities/classify` puts a copy of it into the folder where you are, as `utilities/classify.yml`, and you change that.

## A library of your own

`tests.yml` would be useful for other documents, too. Copying it into each project means that you repair it in each project. Put it into a folder of its own instead:

```bash
mkdir -p ~/orchestrations/dev
cp agent/tests.yml ~/orchestrations/dev/
```

Then tell Circuitry about the folder, in `~/.config/circuitry/config.json`. Add the `runtime` part to what is there:

```json
{
  "runtime": {
    "library": {
      "sources": [
        {"type": "curation"},
        {
          "type": "folder",
          "name": "mine",
          "path": "~/orchestrations"
        }
      ]
    }
  }
}
```

`curation` is the library that comes with Circuitry. If you leave it out, it is gone. A bare name is looked for in the sources from the first to the last. The name of an entry is its path in the folder, so from now on this works everywhere:

```bash
cof info dev/tests
cof run dev/tests -e folder=durations
```

In a document, you can say which source you mean:

```yaml
- type: use
  name: tests
  ref: mine:dev/tests
  inputs:
    folder: {from: input.repo}
```

The first time, `cof run` asks you something:

```
.../orchestrations/dev/tests.yml needs: shell
Allow it? (recorded for this document until it changes) [y/N]:
```

A document that is called by `ref` could have been written by anybody, even if this time it was you. So Circuitry says what it can do, here to start a program, and wants a yes. It asks again only when the file has changed. Chapter 12 explains the question, and what your yes means.

A library can also be a folder in a repository on GitHub, for a team. Its `type` is `github`. `cof library refresh` fetches it, and nothing else ever does, so a run can't get another version of a document than the one you fetched. The [page about library sources](../library-sources.md) shows how to set it up.

## The agent so far

The agent's document had grown to more than 300 lines. Now each of its big jobs is a document with an interface:

![The agent as five documents. Arrows show what each one is given, and dashed arrows what it gives back.](../assets/guidebook/agent-documents.svg)

- `agent/bug.yml` has everything that was in `look` for a bug: `context`, `bench`, `reasons`, `plan`, `file`.
- `agent/repair.yml` is what was in `repair`. Its `finally` is now at the top of the document, beside `effects`.
- `agent/research.yml` has been a document since chapter 9. It got an interface, and the voice.
- `agent/tests.yml` you know. The other two call it.
- `triage.yml` keeps the facts, the drafts, the decision and the summary.

This is the decision, as it is now:

```yaml
- type: if
  name: look
  if:
    mode: cel
    expr: >-
      state.prime.facts.value.kind == 'bug'
      && state.prime.facts.value.error != ''
  then:
    - type: use
      name: bug
      path: agent/bug.yml
      inputs:
        issue: {from: input.issue}
        error: {from: prime.facts.value.error}
        repo: {from: input.repo}

    - type: yield
      name: plan
      template: "{{prime.look.bug.value.plan}}"
  else:
    - type: if
      if:
        mode: cel
        expr: "state.prime.facts.value.kind == 'question'"
      then:
        - type: use
          name: research
          path: agent/research.yml
          inputs:
            question: {from: input.issue}
            repo: {from: input.repo}

        - type: yield
          name: plan
          template: "{{prime.look.research.value.answer}}"
      else:
        - type: prompt
          name: plan
          template: |
            This issue is a {{prime.facts.value.kind}}. Nobody has
            looked at the code. Say in two sentences what the
            maintainer has to decide or to ask for.

            Issue: {{input.issue}}
```

What a bug needs is one word here, and the details are in the file with that name.

The paths got shorter, too. The error that `bug.yml` searches for is `input.error`, wherever it came from. In the loop of `repair.yml`, the condition no longer knows about exit codes:

```yaml
while:
  mode: cel
  expr: "state.prime.tests.value.passed == false"
```

The agent does what it did before. The models get the same prompts, word for word, except the one that now has a voice. That is the test for such a change: if the answers are different afterwards, you did more than take the document apart.

The documents are [`examples/10-composition.yml`](examples/10-composition.yml), which is `triage.yml`, and the folder [`examples/agent`](examples/agent/). Run the agent as before. You can now also run a part alone, which is quicker when you work on it:

```bash
cof run agent/research.yml -e repo=durations \
  -e question="How do I get minutes instead of seconds?"
```

## When is it worth a document?

Not every group of steps should become a file. Three reasons are good ones:

- It is needed in more than one place, like the tests.
- You can say in one sentence what it takes and what it gives back.
- It should be allowed less than the rest. In chapter 9, the reflector got its own document because a plan may use the tools of the document that it is in.

"It is long" is not enough. A document of twenty steps that all read each other's values has no place to cut. You notice it when you write the interface, and it needs ten inputs.

There is a third way to name a document, beside `path` and `ref`: `inline` takes the text of one. With it, a run can carry out a document that a model has just written. The text is a template, and is filled in from your state before the document starts. Only the paths to its own steps wait until those have run. A reflector does the same, and checks more on the way. What such a document may do is in chapter 12.

## What goes wrong

**Reading the inside of a document with an interface.** Only the outputs come back, so this is a gap:

```yaml
# ✗ at run time: pytest is a step inside tests.yml
- type: use
  name: tests
  path: agent/tests.yml
  inputs:
    folder: {from: input.repo}

- type: yield
  name: note
  template: "{{prime.tests.pytest.value}}"
```

Write `prime.tests.value.report`. If what you need isn't among the outputs, add it to the interface.

**An output that is always empty.** The `path` of an output goes to the document's own state, and a misspelled one is a gap like any other. Nothing warns you. Run the document alone once, and look at what it prints.

**A list goes through a template.** `options: "{{input.options}}"` makes a text of the list, with its quotation marks rewritten as in chapter 5, and the run stops with "could not be converted". Write `{from: input.options}`.

**The document counts on its caller.** `research.yml` can't ask what kind of issue it is. Under `prime.facts` it finds nothing, because `facts` is a step of its caller. Whatever it needs has to come in as an input.

**Two documents call each other.** That would never end, and `cof check` refuses it. It says `Cycle:` and shows the way round.

**The document isn't there.** For a `ref` that none of your libraries has, `cof check` says "did not resolve in any configured library source" and names the libraries it asked. `cof run` refuses to start for the same reason, so no step is wasted. `cof list` shows the names there are.

**The wrong file.** A `path` is looked for beside the document that names it first, and only then in the folder in which you run `cof`. So `agent/bug.yml` gets `agent/tests.yml`, also when there happens to be another `tests.yml` where you are; `cof check` and the run warn you that there are two. `meta.resolved_path` says which file it was.

## In short

- `use` runs another document as one step. It sees only its inputs, and you see only its outputs.
- The `interface` says what a document takes and gives back. A missing `required` input is an error before anything runs.
- `path` names a file, `ref` an entry of a library.
- Your own library is a folder and a few lines in your configuration.
- Take a document apart where the interface is small.
