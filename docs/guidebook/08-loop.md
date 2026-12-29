# Loop

A `loop` runs the same steps more than once. At the end of this chapter you can do something for each entry of a list, repeat a piece of work until it is good enough, let each pass learn from the one before, and set a limit. The agent repairs the code and runs the tests until they pass.

## Once for each

Three issues came in overnight. What kind is each of them?

```yaml
effects:
  - type: loop
    name: kinds
    each:
      in: input.issues
      as: issue
    collect: kind
    body:
      - type: prompt
        name: kind
        template: |
          Is this issue a bug, a feature or a question?
          Answer with the one word, nothing else.

          Issue: {{issue}}

  - type: yield
    name: list
    template: |
      {{#prime.kinds.collected.value}}
      - {{.}}
      {{/prime.kinds.collected.value}}
```

A list is easier to write in a file than on the command line. This is `issues.json`:

```json
{
  "issues": [
    "parse_duration fails on 1h30m with ValueError: ...",
    "Please support days, like 2d.",
    "How do I get minutes instead of seconds?"
  ]
}
```

```bash
cof run kinds.yml --state issues.json
```

```
Run succeeded

prime.list.value
- Bug
- Feature
- Question

Totals: 1.0s  ·  5 effects  ·  ↑127 ↓3 tok
```

The steps under `body` run once for each entry of the list. One time through is a *pass*. `each.in` is the path to the list, without braces, and `as` gives the entry a name for the time of the pass. In the template it is `{{issue}}`, with nothing before it.

![Three passes, one for each entry of the list, and the list of their results.](../assets/guidebook/loop-each.svg)

Every pass has a place of its own in the state, `iter_0`, `iter_1` and so on, and the count starts at 0. The answer about the second issue is at `prime.kinds.iter_1.kind.value`. But mostly you want all of them. `collect: kind` puts the value of the step `kind` from every pass into one list, in the order of the passes, at `prime.kinds.collected.value`. From there, a section (chapter 4) puts it into a text, and another loop could go through it.

## A list that the run finds

You could have written three prompts for three issues. A loop is for when you don't know the number. The agent has this problem with failing tests: it wants to ask about each of them, and only `pytest` knows how many there are.

`pytest` prints a line for each, such as `FAILED test_durations.py::test_hours_and_minutes`. The tool `regex` finds all pieces of a text that fit a pattern, and gives a list:

```yaml
- type: tool
  name: failing
  provider: regex
  params:
    pattern: "^FAILED (\\S+)"
    flags: [MULTILINE]
    input: {from: prime.look.bench.tests.value}

- type: loop
  name: reasons
  each:
    in: prime.look.failing.value
    as: test
  flow: tree
  max_concurrency: 4
  collect: reason
  body:
    - type: prompt
      name: reason
      template: |
        Why does the test {{test}} fail?
        One sentence: what does the code do wrong?

        The code:
        {{prime.look.context.search.value}}

        What the tests say:
        {{prime.look.bench.tests.value}}
```

The list has to be a real list. A tool can make one, and so can a prompt with `prompt_type: array` and a schema.

`flow: tree` starts all passes together, as with the steps of a group, and `max_concurrency` says how many may run at a time. The steps inside one pass still go one after the other. The collected list has the order of the entries, whichever pass was done first. Use a tree when no pass needs to know about another one, which is nearly always so when you go through a list.

**When the list may be long.** A loop over a list ends by itself, but ninety failing tests are ninety prompts. `max_iterations: 20` is a limit, and a list that is longer fails the loop before the first pass, so that you don't believe later that everything was looked at. If the first twenty are enough for you, say so:

```yaml
- type: loop
  name: reasons
  max_iterations: 20
  each:
    in: prime.look.failing.value
    as: test
    truncate: true
  body:
    - type: prompt
      name: reason
      template: "Why does the test {{test}} fail? One sentence."
```

How many were left out is in the state, at `prime.look.reasons.value.termination.unvisited`.

## Again, until it is good enough

In chapter 3, a prompt took a promise out of a reply, and put in another one. Once is not always enough. Here one prompt writes and another one criticizes, until there is nothing left to criticize:

```yaml
effects:
  - type: loop
    name: talk
    while:
      mode: cel
      expr: "size(state.prime.critic.value.promises) > 0"
    min_iterations: 1
    max_iterations: 4
    body:
      - type: prompt
        name: reply
        template: |
          Reply as the maintainer to whoever filed this issue.
          Three sentences.

          Issue: {{input.issue}}
          {{#prime.talk.prev}}

          Your last draft was:
          {{prime.talk.prev.reply.value}}

          Write it again without these promises:
          {{#prime.talk.prev.critic.value.promises}}
          - {{.}}
          {{/prime.talk.prev.critic.value.promises}}
          Answer with the new text only.
          {{/prime.talk.prev}}

      - type: prompt
        name: critic
        prompt_type: json
        schema:
          type: object
          properties:
            promises:
              type: array
              items: {type: string}
          required: [promises]
        template: |
          Find every promise in this text: everything that the
          writer says they will do, or that will happen.
          Return ONLY a JSON object with one field, "promises",
          a list of quotations. If there is none, the list is [].

          Text:
          {{prime.reply.value}}
```

Instead of a list, this loop has a condition, under `while`. It is the same as the one of an `if` (chapter 7), with the same modes, and it means: go round again, as long as this is a yes. Here a rule is enough. Are there any promises left?

We gave it the issue about `1h30m`, and the larger of our two models went round three times. Each draft had three sentences. These are the last ones, with what the critic found:

- First pass: "I'm aiming to get this into a release later this week." The critic quoted this sentence.
- Second pass: "Let me know what you find and I'll take it from there." The critic quoted "I'll take it from there."
- Third pass: "It would help if you could confirm it holds up on your inputs ..." Nothing to quote, and the loop ended.

The second draft shows why it is a loop. The promise was gone, and a new one was there.

**What a pass knows of the one before.** `{{prime.talk.prev.reply.value}}` is the reply of the last pass, and `{{prime.talk.prev.critic.value.promises}}` what the critic said about it. In the first pass there is no pass before it, so `prev` isn't there. That is why everything that has to do with it stands in a section: the first time, the prompt ends after the issue. This is the part to get right in every such loop. A pass that doesn't read the one before it does the same work again and hopes for better luck.

**When the condition is asked.** Before every pass. But before the first one there is nothing to ask about: no critic has said anything, the path is a gap, a gap is a no, and the loop would be over before it began. `min_iterations: 1` lets the first pass run without asking.

**The limit.** If the critic always found something, this loop would never end. A loop has no limit unless you write one, and a loop with a `while` should always have one. `max_iterations: 4` stops it after four passes, good or not. Take the number of passes that you'd be willing to pay for. A limit for the whole run, in minutes, tokens or dollars, is in chapter 15.

The condition can also be a question to a model. A yes means another pass, so ask "Does this reply still promise something?" and not "Is it good now?".

## It corrects what you look at

There is more to see in that run. All three drafts of the reply had this sentence in them:

```
I've pushed a fix on the `fix/compound-duration` branch that
tokenizes repeated number/unit groups and sums them.
```

There is no such branch. Nobody has fixed anything. The model made it up in the first pass and carried it through to the end. The critic had read it three times, and it was right to say nothing. The question was about promises, and this is no promise. It is a false report.

So a loop makes a text better in the one respect that you ask about, and leaves everything else as it is. More passes don't help with that. Another question does, or a check that isn't a model at all.

## Where everything is

A step in a loop has more than one value, one for each pass. So there are several paths to it, and which one you need depends on where you stand.

**Inside the loop,** in the body and in the condition, leave out the names around the loop. The path begins with what is in the loop:

- `prime.reply.value`: this pass.
- `prime.talk.prev.reply.value`: the pass before. For this one, the loop needs a name, and its passes have to run one after the other.
- `{{issue}}`: the entry, under the name you gave it with `as`. In a rule it is `state.issue`.
- `{{_loop_index}}`: the number of the pass, from 0.

**After the loop,** begin at the top, as everywhere:

- `prime.talk.last.reply.value`: the last pass that was completed.
- `prime.talk.iter_0.reply.value`: a certain pass.
- `prime.kinds.collected.value`: one step from all passes, if there is a `collect`.

If the loop is in a group, the group's name belongs in its path, as everywhere. The agent's loop is in a group called `repair`. After it, the last pass is `prime.repair.attempts.last`, and inside it, the pass before is `prime.repair.attempts.prev`. Inside the loop, you may leave out the names around it: `prime.attempts.prev` is the same pass.

What was there before the loop, you read inside it as you always did: `{{input.issue}}`, or `{{prime.look.plan.value}}`. If a step in the loop has the same name as one before it, the name means the step in the loop.

**Without a name,** a loop has no `iter_0`, no `last` and no `prev`. Each pass writes over the one before, and after the loop you find the last one at `prime.reply.value`. Give a loop a name, unless you are sure that nobody will ever ask how it got there.

## Why did it stop?

A loop with a `while` can end in two ways: the condition was a no, or the limit was reached. The run goes on after both. To the next step they are not the same, so look:

```yaml
- type: if
  name: done
  if:
    mode: cel
    expr: >-
      state.prime.talk.value.termination.reason
      == 'condition_false'
  then:
    - type: yield
      name: text
      template: "{{prime.talk.last.reply.value}}"
  else:
    - type: yield
      name: text
      template: |
        Four drafts, and each promises something.
        Please write this reply yourself.
```

| `termination.reason` | What happened |
| --- | --- |
| `condition_false` | the `while` was a no |
| `max_iterations_reached` | the limit ended it |
| `collection_exhausted` | every entry had its pass |
| `collection_unresolved` | `each.in` led to no list; there was no pass |
| `condition_error` | the condition had no answer |
| `error` | a pass failed |

Next to it is `iterations`, the number of passes. In a loop with a `while` and `on_error: continue`, the passes that failed count, too.

## When a pass fails

A step that fails in a loop fails the pass, and `on_error` on the loop says what then:

| `on_error` | The loop |
| --- | --- |
| `fail` | stops the run; this is what you get if you write nothing |
| `break` | ends, and keeps the passes before |
| `continue` | leaves this pass out, and does the next one |

With `continue`, a list of a hundred issues gets its answers even when one of them breaks the prompt. `collected` then has 99 entries, not 100 with a hole. The number of the pass that failed is in `meta.failed_passes`, and what it did up to there is in its `iter_` entry. If you need to know which answer belongs to which issue, let the step give both.

## Loops in loops

The body can hold any steps, also a group, an `if`, or another loop. With a name, they are a part of the path, as you know it: a step `cause` in a group `why` is `prime.why.cause.value` in this pass, and `prime.talk.last.why.cause.value` after the loop. The inner loop can go through a list that is a part of the outer one's entry:

```yaml
- type: loop
  name: files
  each:
    in: input.files
    as: file
  body:
    - type: loop
      name: tests
      each:
        in: file.tests
        as: test
      collect: reason
      body:
        - type: prompt
          name: reason
          template: |
            Why does {{test}} in {{file.name}} fail?
            One sentence.
```

Give the two entries different names. And before you write such a thing, ask whether the inner loop wouldn't be better off in a document of its own, which the outer one calls (chapter 10).

## The agent so far

The agent has read the code, knows which tests fail, has asked for the reason of each, and has a plan that takes these reasons into account. Now it does the work. In a new group `repair`, it makes a copy of the repository, as in chapter 6, and then goes round in it:

```yaml
- type: loop
  name: attempts
  while:
    mode: cel
    expr: "state.prime.tests.meta.exit_code != 0"
  min_iterations: 1
  max_iterations: 3
  body:
    - type: tool
      name: before
      provider: fs
      params:
        path: {from: prime.repair.target.value}

    - type: prompt
      name: code
      template: |
        Repair this file. Answer with the whole new file
        and nothing else: no explanation, no backticks.

        The plan:
        {{prime.look.plan.value}}

        The file:
        {{prime.before.value}}

        What the tests say about it:
        {{#prime.attempts.prev}}
        {{prime.attempts.prev.tests.value}}
        {{/prime.attempts.prev}}
        {{^prime.attempts.prev}}
        {{prime.look.bench.tests.value}}
        {{/prime.attempts.prev}}

    - type: tool
      name: save
      provider: fs
      params:
        mode: write
        path: {from: prime.repair.target.value}
        content: "{{{prime.code.value}}}\n"

    - type: tool
      name: tests
      provider: pytest
      timeout_ms: 120000
      params:
        args: [-q, --tb=short]
        cwd: "{{{input.repo}}}/../agent-bench"
        allow_nonzero: true
```

Read the file, write it anew, save it, run the tests. The condition is the exit code of `pytest`: as long as it isn't 0, go round again, three times at most. Nobody's opinion is asked.

A pass learns from the one before in two ways. The file on the disk is the one that the last pass has written. And the prompt gets what the tests said about it. In the first pass, those are the results from `look`.

We ran the agent four times with the larger model. Three times, the first attempt was right. The fourth time, it went like this:

![Two passes of the repair. The error that the tests find in the first pass is read by the second one, which repairs it.](../assets/guidebook/loop-while.svg)

The first attempt had the right idea and a mistake in it: a name that was used before it was there. That made things worse. Three tests failed now, and before it had been two. The second pass got its own code back, with the line and the message, `NameError: name 'segment' is not defined`, and put it right.

This is the difference from chapter 7. There, a model said what it thought of a plan. Here the world answers.

After the loop, a last step keeps the change, because the copy is about to go: `git diff` prints it, and its value is in the state. Then `finally` removes the copy. The summary ends with the diff and with what the tests said. Your own files are as they were, and you decide what to do with the change. In the last chapter, the agent opens a pull request with it.

The whole document is [`examples/08-loop.yml`](examples/08-loop.yml). In short form:

```
facts           a prompt with a schema
drafts          a tree: title, reply
look            an if: is it a bug with an error message?
  context       a tree: search, history, related
  bench         checkout, tests, clean_up
  failing       the names of the tests that fail
  reasons       a loop: why does each of them fail?
  plan          a prompt
  file          the file with the error, but no test file
  plan          the other way: only a prompt
repair          if a test fails, and a file was found
  checkout
  target        where the copy of that file is
  attempts      a loop: before, code, save, tests
  diff          what has changed
  clean_up
summary         a yield
```

`file` is the first file in which the search found the message. It skips every path with `test` in it. Tests often contain the message, too, and an agent that may rewrite the test makes it pass without repairing anything.

The second look from chapter 7 is gone. The tests say more. But they are needed: `repair` only runs if a test fails, because without one nobody could tell whether the repair works.

One thing hasn't changed since chapter 5. `pytest` runs code that a model has written, with your permissions. The copy protects your files from the agent's edits, not your computer from its code. Chapter 12 says what does.

**With the small model,** the loop goes round three times and stops at its limit. It wrote the same wrong pattern in every pass, read the same two errors, and wrote it again. We gave it a different prompt, and one more step that explains the error first. We let every pass start from the original file, and showed it the attempt that had failed. In twenty-nine runs, it found the repair four times, and always in the first pass. A loop hands a model its mistakes. If the model can't see what is wrong with them, the next pass is no better than the last, and costs as much. When a loop stops at its limit, don't raise the limit. Look at what the passes did, and change the prompt or the model.

## What goes wrong

**The path leads to no list.** That is a gap, not an error. The loop does nothing, the run succeeds, and there is a warning on the terminal:

```yaml
# ✗ at run time: the prompt answers with a text, not a list
- type: prompt
  name: failing
  template: |
    List the tests that fail:
    {{prime.look.bench.tests.value}}

- type: loop
  name: reasons
  each:
    in: prime.failing.value
    as: test
  body:
    - type: prompt
      name: reason
      template: "Why does the test {{test}} fail? One sentence."
```

```
WARNING: Loop collection path 'prime.failing.value' resolved to
str instead of list; running zero iterations
```

A path that doesn't begin with `input`, `prime` or `runtime` (or with the entry of an outer loop) is an error of `cof check`.

**The condition reads something from before the loop.** Then its answer never changes, and the loop runs to its limit, or not at all. The condition has to look at something that the body writes.

**The first pass, every time.** `iter_0` in the body is the first pass, also in the fifth:

```yaml
# ⚠ every pass reads the trace of the first one
- type: loop
  name: reasons
  each:
    in: input.tests
    as: test
  body:
    - type: prompt
      name: trace
      template: "Which function does {{test}} call? The name only."
    - type: prompt
      name: reason
      template: |
        Why does {{test}} fail? It calls
        {{prime.reasons.iter_0.trace.value}}.
```

`cof check` warns about it. What was meant is `{{prime.trace.value}}`, the trace of this pass.

**The step is looked for in the loop itself.** `{{prime.talk.reply.value}}` is empty, after the loop and inside it. Under the name of the loop are its passes, not its steps. Write `last`, or one of the other paths from above. `cof check` warns about this one, too, and names the path that has the value.

**`collect` without a name.** The list needs a place, and only a loop with a name has one:

```yaml
# ✗ give the loop a name
- type: loop
  collect: reason
  each:
    in: input.tests
    as: test
  body:
    - type: prompt
      name: reason
      template: "Why does the test {{test}} fail? One sentence."
```

**The body does the work of the loop.** A prompt in the body that says "summarize all of these issues" doesn't need a loop, or the loop doesn't need that prompt. One entry, one task.

## In short

- `each` runs its body once for each entry of a list, `while` as long as a condition is a yes.
- `collect` puts one step's value from every pass into a list.
- `prev` is the pass before. Without it, a loop repeats itself.
- Give every `while` a `max_iterations`, and ask afterwards why it stopped.
- A loop corrects what its condition looks at. If you can, let that be a program and not an opinion.
