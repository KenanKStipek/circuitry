# First run

At the end of this chapter you have a document of your own that asks a language model two questions, one after the other, and you know where to find everything that happened while it ran.

## Install

Circuitry needs Python 3.10 or newer, and a language model to talk to. The model can run on your own computer or at a provider.

```bash
curl -fsSL https://kenankstipek.github.io/circuitry/install.sh | sh
cof setup
```

The first line installs the command `cof`. The second one looks for models that you can already use, asks which one you want, and writes your answer into a file, `~/.config/circuitry/config.json`.

If `cof setup` finds nothing, you have two ways to go on:

- **A model on your computer.** Install [Ollama](https://ollama.com), and get a model with `ollama pull` and its name. It costs nothing to run, and nothing you type leaves the machine.
- **A model at a provider.** Put your key into the environment, for instance `export OPENAI_API_KEY=...` or `export ANTHROPIC_API_KEY=...`.

Then run `cof setup` again. `cof doctor` tells you at any time what works and what is missing.

## Hello

Circuitry comes with a library of small documents. Run the smallest one:

```bash
cof run learn/hello -e name=World
```

It first prints which file and which settings it uses, and then the result:

```
Run succeeded

prime.greet.value
Hello, World! ...

I'm here to greet you with a sprinkle of creativity—imagine a
world where every sunrise is a new adventure, every conversation
is a bridge, and every smile is a ripple of joy. ...

Totals: 5.1s  ·  2 effects  ·  ↑17 ↓79 tok
```

A small model on a laptop wrote this one. Yours will say something else. The last line says how long the run took and what it used: 17 tokens went to the model, 79 came back. A *token* is the unit that models read, write and charge for, a little less than a word.

`-e name=World` gave the document an *input*. Try another name.

## Your own document

Somebody has filed a bug report for a program of yours. Before you do anything else, two things have to happen: find out what kind of report it is, and answer the person. Write this into a file, `triage.yml`:

```yaml
effects:
  - type: prompt
    name: kind
    template: |
      Is this issue a bug, a feature or a question?
      Answer with the one word, nothing else.

      Issue: {{input.issue}}

  - type: prompt
    name: reply
    template: |
      Reply as the maintainer to whoever filed this issue
      (it is a {{prime.kind.value}}).
      Thank them and say what happens next. Two plain sentences.

      Issue: {{input.issue}}
```

It is YAML, a format for structured text: names and values, with the indentation showing what belongs to what. `effects` is the list of what the document does, in order. Each entry is a *step*. (The reference and the program's messages call a step an *effect*, which is the same thing.) Both of these steps are prompts: text that goes to a model.

What stands in double braces is filled in when the step runs. `{{input.issue}}` is an input, like the name before. `{{prime.kind.value}}` is what the step named `kind` answered. That is the whole trick of the language. A step has a name, and every later step can read what it left under that name.

```bash
cof run triage.yml --out run.json \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

```
Run succeeded
State written: run.json

prime.reply.value
Thank you for reporting this bug. We'll investigate and fix the
issue so that parse_duration works correctly for 1h30m.

Totals: 0.9s  ·  3 effects  ·  ↑113 ↓29 tok
```

Read that answer again. *We'll fix the issue?* Nobody told the model to promise that. It is a polite sentence that sounds right, and it commits you to something. We come back to it in a minute.

## What the run wrote down

`--out run.json` saved everything that happened. The file is JSON. Here is the interesting part of it, written as YAML, which is easier to read:

```yaml
input:
  issue: "parse_duration fails on 1h30m with ValueError: ..."
prime:
  kind:
    value: Bug
    meta:
      adapter: ollama
      model: molmo3:8b
      prompt_sent: "Is this issue a bug, a feature or a ..."
      tokens_sent: 53
      tokens_received: 1
  reply:
    value: "Thank you for reporting this bug. We'll ..."
    meta:
      prompt_sent: "Reply as the maintainer to whoever filed
        this issue (it is a Bug). ..."
```

This is the *state* of the run. It is a tree, and it has the shape of your document: under `prime`, one entry for each step, with the step's name. Each has a `value`, what the step produced, and `meta`, everything about how: which model, how many tokens, when, and what went wrong if something did.

`prompt_sent` is the exact text that the model got, after the braces were filled in. When an answer surprises you, look there first. More often than not the model answered well, and the question wasn't the one you had in mind.

The names in the document and the paths in the state are the same names. `{{prime.kind.value}}` in the second prompt is the path to `value` in the first step's entry. Chapter 4 is about this tree. For now it is enough to know that nothing is hidden: what a later step can read, you can read too.

## Say what you mean

Back to the promise. The prompt said "say what happens next", and the model made something up. Tell it what happens next:

```yaml
  - type: prompt
    name: reply
    template: |
      Reply as the maintainer to whoever filed this issue
      (it is a {{prime.kind.value}}).
      Thank them, and say that somebody will look at it this week.
      Promise nothing else. Two plain sentences.

      Issue: {{input.issue}}
```

```
prime.reply.value
Thank you for reporting this bug. We'll take a look at it this
week.
```

The promise is gone. Run it a few more times before you believe it. Some models give the same answer to the same question, others choose new words each time, and a prompt that worked once has only worked once. This is what working with models is like: you don't correct the answer, you correct the question, and then you check more than once. (Five runs of this one gave five answers without a promise.)

## When it doesn't run

Models are vague; documents aren't. If you misspell a key, Circuitry tells you before anything runs:

```bash
cof check triage.yml
```

```
Invalid
 - effects[0]: unknown key 'tempalte' on a 'prompt' effect —
   did you mean 'template'? As written it is ignored.
 - effects[0]: value is not valid under any of the given schemas
   ('template' is a required property)
```

`effects[0]` is the first step; the count starts at 0. The second line is the same mistake seen from the other side: the step has no `template`. `cof run` makes the same check before it starts, so a broken document never gets halfway. Get into the habit of `cof check` all the same. It is instant, and it costs nothing.

## In short

- A document is a list of steps. A step has a type and a name.
- `{{input.x}}` reads an input, `{{prime.step.value}}` what an earlier step produced.
- `cof check` finds mistakes in the document, `cof run` runs it, `--out` saves everything that happened.
- `prompt_sent` in the saved state is the question the model really got.
