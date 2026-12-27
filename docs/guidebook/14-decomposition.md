# Decomposition

A prompt can be too much for a model in two ways: its input is too long, or it asks for too many things at once. At the end of this chapter you can have Circuitry cut up the input, and put the answers together again. You can have a model take a large task apart, and you know why its plan is a draft for you to read. The agent finds out whether a bug has been reported before.

## A list that is too long

Before anybody repairs a bug, it is good to know whether somebody else has reported it, too. We have the open issues of our small library in a file, 150 of them, each with its number. Here are three of them:

```json
{
  "open": [
    "107: Weeks as a unit, please: 5w",
    "108: The import takes 400 ms on my machine",
    "171: 1h20m is refused, 30m works"
  ]
}
```

They are in [`examples/open-issues.json`](examples/open-issues.json). Twenty-five of them report what our issue reports, in other words: a duration with two units is refused. This document, `agent/duplicates.yml`, looks for them:

```yaml
interface:
  inputs:
    issue:
      type: string
      required: true
    open:
      type: array
      required: true
      description: The open issues, each with its number first.
  outputs:
    same:
      type: array
      path: prime.same.value
      description: The numbers of the issues that report the same.

effects:
  - type: prompt
    name: same
    prompt_type: array
    schema:
      type: array
      items: {type: integer}
    split:
      budget_tokens: 500
    template: |
      A new issue has come in. Which issues of the list below
      report the same problem? Return ONLY a JSON array with
      their numbers, or [] if there is none.

      The new issue: {{input.issue}}

      The list:
      {{#input.open}}
      {{.}}
      {{/input.open}}
```

```bash
cof run agent/duplicates.yml --state open-issues.json \
  --out run.json \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

New are the two lines with `split`. The prompt is some 1,700 tokens long, and `budget_tokens` allows 500. So Circuitry cuts the list into six parts, asks the same question about each, and makes one list of the six answers. The step after this one reads `prime.same.value`, as if there had been one prompt.

Our small model could have read the whole list at once. It has room for much more. We tried how well it does with and without `split`:

| The list | Right, of 25 | Wrong |
| --- | --- | --- |
| whole | 5 | 3 |
| in 6 parts | 12 | 2 |
| in 9 parts (`budget_tokens: 300`) | 15 | 2 |

In a long list a model loses track, and a small one sooner than a large one. The larger model found 20 with the whole list, in both runs. With parts it found 22 and 23, and it never named a wrong one.

So there are two reasons to split. The first is that a text doesn't fit. We gave the small model 1,500 issues, and this came back:

```
input length (23000 tokens) exceeds the model's maximum context
length (16384 tokens)
```

The second comes much earlier: the model does better with less in front of it.

## How the cut is made

No model takes part in it. Circuitry looks for the value that takes up most of the prompt, here `input.open`, and cuts that one. Everything else, the question and the new issue, is in every part.

- A list is cut between two entries, never inside one.
- An object is cut between two fields.
- A text is cut at an empty line if there is one, or else at the end of a line, of a sentence, or of a word.

The parts then run like a loop with `flow: tree` (chapter 8), all together, or as many at a time as you allow with `max_concurrency` under `splitting` in the configuration (below).

**The budget is an estimate.** Circuitry counts one token for every four characters. For plain English that is close. Our list had 2,372 tokens, not 1,700, and a log file full of numbers had more than twice the estimate. Leave room for that, and for the answer: half of what the model can read is a good upper limit.

You can also set the budget for all prompts, in the configuration. Every model has its own room, so there can be one number for each, and `max_input_tokens` for the others:

```json
{
  "runtime": {
    "complexity": {
      "splitting": {
        "enabled": true,
        "models": {"molmo3:8b": 6000},
        "max_input_tokens": 20000
      }
    }
  }
}
```

This is a safety net for the day when somebody passes a very long issue. The budget in a step says something else: that this step works better in small pieces. It wins over the configuration, and works also when `splitting` is off. `split: {enabled: false}` keeps a step whole in any case.

## How the answers come together

It depends on what the prompt gives:

| The answer is | The parts are |
| --- | --- |
| a list (`array`, or `json` with a list) | put one after the other, in one list |
| a text | put one below the other |
| everything else | merged by a prompt that you write |

Two numbers can't be put one after the other, and neither can two objects. So for everything else you have to say what to do. Which of the 150 issues is the most urgent one? Ask that about each part, and then ask again about the winners:

```yaml
- type: prompt
  name: first
  prompt_type: json
  schema:
    type: object
    properties:
      number: {type: integer}
      why: {type: string}
    required: [number, why]
  split:
    budget_tokens: 500
    merge:
      template: |
        Each of these issues was the most urgent one in its
        part of a list. Which one is the most urgent of all?
        Return ONLY a JSON object with its "number" and "why".

        {{#parts}}
        {{number}}: {{why}}
        {{/parts}}
  template: |
    Which one of these issues should be repaired first?
    Return ONLY a JSON object with two fields: "number", and
    "why", one short sentence that also says what the issue is.

    {{#input.open}}
    {{.}}
    {{/input.open}}
```

In `merge.template`, `parts` is the list of the answers. The merged answer has the same form as each of them.

This doesn't work for every question. The most urgent issue of all is also the most urgent one in its part, so nothing is lost on the way. But "Which wish is the most frequent?" can go wrong: a wish that comes second in every part might be the first in the whole list, and it never reaches the merge. Before you split a question, ask yourself whether the answers of the parts are enough to answer it.

## What happened

The state says for each prompt whether it was cut, and how:

```bash
jq .prime.same.meta.decomposition run.json
```

```yaml
decomposed: true
trigger: size
estimated_tokens: 1728
budget: 500
split:
  path: input.open
  kind: list
  parts: 6
  sizes: [355, 349, 348, 352, 353, 22]
outcome: decomposed
reason: null
```

If one part fails, the answers of the others are thrown away, and the prompt is sent whole after all. Then `outcome` is `run_as_is`, and `reason` says why. The same happens when there would be more than 16 parts, or when a single entry is longer than the budget. So look here when a run succeeds and the answer is poor. If you would rather have an error, set `on_failure: fail` under `splitting`. For more parts, there is `max_parts`, in the step or in the configuration.

## A task that is too large

Now the other kind. The repair is done, and four texts have to be written about it. This is `publish.yml`:

```yaml
effects:
  - type: prompt
    name: texts
    prompt_type: json
    schema:
      type: object
      properties:
        commit: {type: string}
        changelog: {type: string}
        readme: {type: string}
        reply: {type: string}
      required: [commit, changelog, readme, reply]
    template: |
      A bug has been repaired. Write four texts about it, and
      return ONLY a JSON object with four fields:

      1. "commit": a commit message. One line of at most 50
         characters, an empty line, and why the change was
         needed.
      2. "changelog": one sentence for the users of the library
         that says what works now.
      3. "readme": a paragraph for the README that explains which
         durations can be written, with three examples.
      4. "reply": an answer to whoever filed the issue. Thank
         them, and say what was wrong. Three sentences.

      The issue: {{input.issue}}

      The change:
      {{input.change}}
```

The input is short, only the issue and the diff that the agent has printed, and there is nothing to cut in it. What is too much is the task. The larger model wrote all four texts well. The small one left out why the change was needed, and wrote for the README that units are "separated by spaces", which is wrong.

![Two ways to cut a prompt. If the input is too long, each part gets the whole question. If the task is too large, each part gets the whole input.](../assets/guidebook/two-cuts.svg)

A list can be cut by a program. To take a task apart, somebody has to understand it. So here a model does it, and the score from chapter 13 says when:

```json
{
  "runtime": {
    "complexity": {
      "scoring": {"enabled": true},
      "decomposition": {
        "enabled": true,
        "threshold": 23,
        "max_depth": 1
      }
    }
  }
}
```

If a prompt has a score above the `threshold`, Circuitry doesn't send it. It asks the model for a plan: a document that does the same work in several steps. The plan is checked like that of a reflector (chapter 9). It may have at most `max_chunks` parts, 8 if you say nothing, and its last step has to be called `merge` and give an answer of the same form as the prompt would have. Then the plan runs, and its result takes the place of the answer.

We put this beside the bands from chapter 13. This is the order in which the prompts were sent, with their scores:

```
texts             23.7   not sent: above the threshold
  plan            55.4   qwen4
  parts.commit    14.3   molmo3:8b
  parts.changelog  9.3   molmo3:8b
  parts.readme    11.2   molmo3:8b
  parts.reply      9.3   molmo3:8b
  merge           27.3   qwen4
```

One hard prompt has become four easy ones for the small model. That is the idea.

## Read the plan

And this is what came of it. The reply to the person who had filed the issue ended with "We will investigate further to determine the cause." The bug had been repaired. In another run, the README said that hours and minutes are "separated by colons".

You can find out why, because `--decompose-out` writes every plan into a folder:

```bash
cof run publish.yml --state change.json --decompose-out plans
```

(`change.json` holds the two inputs, `issue` and `change`.)

This is a piece of one, as the larger model wrote it:

```
- type: prompt
  name: reply
  prompt_type: text
  template: |
    Write a three-sentence reply to the person who filed this
    issue: thank them, then say what was wrong.

    {{input.issue}}

    Return ONLY the reply.
```

It is a good prompt, except for one thing. The step doesn't get the change, so it can't know that there is one. We looked at four plans, and all four had this mistake. The planner wanted to keep each part small, and it doesn't see what the parts will answer.

It wasn't cheap, either. The larger model took 25 to 40 seconds for all four texts in one prompt. With the plan, it was a minute and a half. In one of three runs the plan wasn't in the right form, so the prompt was sent whole after all, and the time for the plan was lost.

So don't switch this on for everything. We see two uses for it:

- **No model that you can use does the whole task well.** Then parts are better than nothing, and the time is worth it.
- **As a draft.** Let the model take the task apart once, read the plan, repair it, and make it a document of your own. It is a file like any other, and `cof run` runs it.

We did the second. The change went into the reply. And `merge` had to go: it was a prompt that copies four texts into an object, and that is no work for a model. An interface with four outputs does it for nothing. The result is [`examples/agent/texts.yml`](examples/agent/texts.yml). It begins like this:

```yaml
interface:
  inputs:
    issue: {type: string, required: true}
    change: {type: string, required: true}
  outputs:
    commit: {type: string, path: prime.parts.commit.value}
    changelog: {type: string, path: prime.parts.changelog.value}
    readme: {type: string, path: prime.parts.readme.value}
    reply: {type: string, path: prime.parts.reply.value}

effects:
  - type: dynamic
    name: parts
    flow: tree
    effects:
      - type: prompt
        name: commit
        template: |
          Write a commit message for this change.

          Change:
          {{input.change}}

          Reported as:
          {{input.issue}}

          Format: one line of at most 50 characters, a blank
          line, then a short paragraph on why the change was
          needed. Return ONLY the commit message.
```

With this document, the small model wrote all four texts in 12 seconds, and there was nothing wrong in them. It is chapter 3 again, a tree of four prompts. That is where most decompositions should end: with you, in a file.

## When a plan fails

A plan may not be valid, or one of its steps may fail. Then the prompt is sent as it was, to the model of the highest band if there are bands, and the run goes on. So switching this on doesn't make a run fail that would have worked. With `on_failure: fail` it does, if you want to know. A plan that failed is written into the folder of `--decompose-out` as well, with the reason at its top, unless it couldn't be read at all.

`max_depth` says how often a part may be taken apart again. We set it to 1, because with the usual 2 the step `merge` had a score of 27 and was itself given to the planner. That made two plans and nine prompts, and the run took six minutes. The reply then began with "Understood. We will investigate the issue further". Each time a task is handed on, a little of it gets lost.

If a prompt is both too long and too large, the length is looked at first.

## The agent so far

The agent takes one more input, `open`, a list of the open issues. If there is one, it asks `agent/duplicates.yml` about them:

```yaml
- type: if
  if:
    mode: cel
    expr: "size(state.input.open) > 0"
  then:
    - type: use
      name: duplicates
      path: agent/duplicates.yml
      inputs:
        issue: {from: input.issue}
        open: {from: input.open}
```

```bash
cof run triage.yml --state open-issues.json -e repo=durations \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

```
summary
parse_duration Fails for 1h30m
Kind: bug
Error: invalid duration
Reported before: 103
Reported before: 121
Reported before: 160
...
```

With the bands from chapter 13, the question about the duplicates went to the larger model, because its score is 29.9, and all 25 were found. The whole document is [`examples/14-decomposition.yml`](examples/14-decomposition.yml).

This ends the third part. The agent is a handful of short documents. It runs with the models that you have, it knows which of them to ask, and you know what it may do on your computer. So far, though, you have sat beside it and watched. The next part is about running it for real.

## What goes wrong

**A part has nothing to say, and says so.** We asked for all lines with an error in a log, or "none". The log was cut into three parts, and the last one had no error in it:

```
12:00:40 ERROR invalid duration: 1h30m
12:02:10 ERROR cannot write state: disk full
12:04:20 ERROR lost the connection to the queue
none
```

Ask for a list instead of a text. An empty list leaves nothing behind.

**The prompt has a `split`, and no way to merge.** For an answer that is neither a text nor a list, `cof check` warns you:

```yaml
# ⚠ two numbers can't be put together
- type: prompt
  name: count
  prompt_type: number
  split:
    budget_tokens: 500
  template: |
    How many of these issues are about time zones?
    Answer with the number only.

    {{#input.open}}
    {{.}}
    {{/input.open}}
```

In the run, this prompt is sent whole. Give it a `merge.template`. Better still, ask for the list of the issues, and count it with `cel`.

**A bigger model against a long input.** A larger model isn't always one with more room. Look up how much a model can read, and split if that isn't enough.

**The planner may not use its tools.** It needs `cel`, `json` and `validate_yaml`. If your configuration has a list of `enabled_tools` (chapter 11) and they aren't on it, every plan fails, and every prompt is sent whole. There is a warning on the terminal.

**The threshold is never reached.** Without a number of your own, it is 80. None of the agent's prompts comes near that. Look at your scores first (chapter 13).

## In short

- `split` with a `budget_tokens` cuts a long input into parts, and asks the same question about each. It needs no plan and no second model.
- Lists and texts are put together by themselves. For everything else, write a `merge.template`.
- Small parts help long before a text is too long to be read.
- `decomposition` has a model take a task apart, if its score is above a threshold. Take the plan as a draft, and read it.
- `meta.decomposition` says what was cut, and why something wasn't.
