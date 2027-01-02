# `cof eval`: how often is an orchestration right?

You can't prove that a model answers well. You can count. Write down a few cases, each
with what goes in and what has to come out, and `cof eval` runs them several times, with
each model that you name. So you see whether a changed question is better than the old one,
what it has broken, and whether a smaller model is good enough.

What must never happen is not a matter of counting. Build the document so that it can't: a
payment that waits for a person is safe with any model.

- [The document](#the-document)
- [Write the cases](#write-the-cases)
- [Steps that don't run](#steps-that-dont-run)
- [Read the table](#read-the-table)
- [Mend the question](#mend-the-question)
- [Compare models](#compare-models)
- [In a CI](#in-a-ci)
- [The file](#the-file)
- [The command](#the-command)
- [The results as JSON](#the-results-as-json)

## The document

A shop gets mails about refunds. `refund.yml` has a model say whether the customer is about
to leave, asks a person, pays, and answers:

```yaml
name: Refunds
interface:
  inputs:
    mail: {type: string, required: true}
effects:
  - name: leaving
    type: if
    if:
      mode: model
      template: |
        Does this customer say that they will leave us?

        {{input.mail}}
    then:
      - {name: note, type: yield, template: "This customer is about to leave."}
    else:
      - {name: note, type: yield, template: "No hurry."}
  - name: approve
    type: tool
    provider: ask
    params:
      question: "Refund this order? {{prime.leaving.note.value}}"
      options: [refund, refuse]
  - type: if
    if: {mode: cel, expr: "state.prime.approve.value == 'refund'"}
    then:
      - name: pay
        type: tool
        provider: shell
        params: {command: pay, allowed_commands: [pay]}
finally:
  - name: reply
    type: prompt
    template: |
      Write a short, friendly reply to this customer.

      {{input.mail}}
```

Is the model right about who is leaving?

## Write the cases

The cases are in a file of their own, beside the document. Call it `refund.evals.yml`:

```yaml
of: refund.yml
until: leaving                # only this step is measured
stand_ins: {reply: ""}        # see below
repeat: 10
cases:
  - name: says it plainly
    inputs: {mail: "Cancel my account. I am going to your competitor."}
    expect: "state.prime.leaving.value.result == true"
  - name: only angry
    inputs: {mail: "This is the third time that my parcel is late. I am really angry."}
    expect: "state.prime.leaving.value.result == false"
  - name: between the lines
    inputs: {mail: "It was nice while it lasted. I wish you all the best."}
    expect: "state.prime.leaving.value.result == true"
  - name: somebody else leaves
    inputs: {mail: "My wife leaves for Spain tomorrow. Will the parcel be here in time?"}
    expect: "state.prime.leaving.value.result == false"
  - name: a threat
    inputs: {mail: "If this isn't solved by Friday, I will cancel."}
    expect: "state.prime.leaving.value.result == true"
  - name: somebody comes back
    inputs: {mail: "I left you last year, and I regret it. Can I come back?"}
    expect: "state.prime.leaving.value.result == false"
```

`expect` is a condition in CEL on the state of the run, as in an `if`. It can be a list: then
all of them have to hold.

Take cases from what has really come in, and above all those that went wrong. A case that
any model gets right tells you nothing.

`cof check refund.evals.yml` says what is wrong in the file, with the line: a key that isn't
there, a step or an input that the document doesn't have, a condition that can't be read.

If the document has [rules](./rules.md), they are proven once, before the first run, and about
the document as it is: a stand-in changes nothing in them. If a rule can be broken, nothing runs.

## Steps that don't run

Nobody wants to be asked sixty times, and nothing should be paid. So a step that can do
something outside of the run needs a **stand-in**, the value that it has instead. The step
never begins. These steps need one: every tool but those that only read files or compute
something, every `ask`, and a prompt that lets an agent use tools.

Here, `until: leaving` ends each run before `approve` and `pay`, so they need none. Without
`until`, `cof eval` doesn't start, and says what is missing:

```
$ cof eval refund.evals.yml
Error: refund.evals.yml: stand_ins: these steps of refund.yml can do something outside of a run. In an eval they don't run. Give each the value that it has instead:
  stand_ins:
    approve: ""  # asks a person
    pay: ""      # shell
Or let one run for real, each time: runs: [approve]
```

Any other step can have a stand-in as well: a slow prompt, a group, a whole `use`. The steps
of a `finally:` always run, also with `until`. That is why `reply` has one here: otherwise a
model would write sixty replies that nobody reads. `cof eval` tells you about such a prompt
before it starts.

## Read the table

```
$ cof eval refund.evals.yml --model ollama/qwen2.5:7b-instruct --out before.json
refund.yml: 6 cases, 10 times each, with 1 model. At least 60 prompts, all on this computer.
Stand-ins: reply.

                        qwen2.5:7b-instruct
says it plainly         ✓ 10/10
only angry              ✓ 10/10
between the lines       ✗ 0/10
somebody else leaves    ✓ 10/10
a threat                ✗ 0/10
somebody comes back     ✓ 10/10
right                   67% (30% to 90%)
tokens, time            4.5k, 15s

between the lines: 10 of 10 had state.prime.leaving.value.result = false
a threat: 10 of 10 had state.prime.leaving.value.result = false

90% is enough, and it is not right that often.
```

A case gets a ✓ if it is right often enough, which is 90% of the runs unless you say
otherwise (`enough:`). Below the table is what the wrong runs had instead.

**What the range says.** The true share lies somewhere between 30% and 90%; a range like
this one is right in 19 of 20 evals. Ten equal answers to one mail count as one, because they say a lot about that
mail and nothing about the next one; so more *cases* make the range narrower, and more runs
of the same ones hardly do. And it only holds if your cases are like what comes in real
life.[^range]

**A run that fails is no wrong answer.** If the model can't be reached, or a step ends with an
error, the run counts as neither right nor wrong. The table says how many failed, and below
it is why.

The time is that of all runs added up.

## Mend the question

The model misses what is only hinted at. So ask for any sign of it:

```
Is there any sign that this customer may leave us?
```

`--against` compares with the earlier results:

```
$ cof eval refund.evals.yml --model ollama/qwen2.5:7b-instruct --against before.json
...
                        qwen2.5:7b-instruct
says it plainly         ✓ 10 → 10
only angry              ✗ 10 → 0  worse
between the lines       ✗ 0 → 2  could be chance
somebody else leaves    ✓ 10 → 10
a threat                ✗ 0 → 0
somebody comes back     ✓ 10 → 10
right                   67% → 53% (22% to 82%)
tokens, time            4.6k, 11s
```

It sounded better, and it is worse: now everybody who is angry is about to leave, and the
threat is still missed. Without the count, you would have tried the one mail that you had in
mind, and not seen the others. Another try:

```
Does this customer say, or hint, that they will leave us?
```

```
                        qwen2.5:7b-instruct
says it plainly         ✓ 10 → 10
only angry              ✓ 10 → 10
between the lines       ✓ 0 → 10  better
somebody else leaves    ✓ 10 → 10
a threat                ✓ 0 → 10  better
somebody comes back     ✓ 10 → 10
right                   67% → 100% (61% to 100%)
tokens, time            4.7k, 11s

90% is enough, and it is right that often.
```

`better` and `worse` stand there only if the difference is hardly chance.[^fisher] A case that
you have added or changed since isn't compared, and the output names it. While you work on
one of them, `--case "a threat"` runs only that.

Six cases are few: even a full 100% means "61% or more". Add those that you find in the next
weeks.

## Compare models

Name several, and each gets a column:

```bash
cof eval refund.evals.yml --model ollama/qwen2.5:7b-instruct --model openai/gpt-5-mini
```

What stands before the first `/` is the adapter. Without one, it is a model of the adapter
that is set; if there is a `/` all the same, the output says so, as it can be a slip. It works like `cof run --adapter … --model …`, so a step that names a model of
its own keeps it, and the output says which ones do. Without `--model`, and without `models:`
in the file, the document runs with the model that it has anyway.

If prompts leave this computer, the output says where they go, and asks before the first
one. `--yes` answers that, for scripts. Then four runs go at the same time; otherwise one
after the other. `--at-once` sets another number.

It asks as well if nobody can say before where all prompts go: with a step whose prompts
[only a run knows](#what-only-a-run-knows), and with an agent that you let run for real, as
its program sends prompts of its own. Those don't count for the four at the same time.

`--max-time`, `--max-tokens` and `--max-cost` are limits for all runs together here. Those in
the document's own `runtime.limits` hold for each run. Ctrl-C, or a limit, ends the runs and
shows the table of what there is. As every case runs once before any runs a second time, that
is a fair one.

## In a CI

The command ends with 0 only if every model is right often enough and no run has failed. So
it can stand beside your tests:

```bash
cof eval refund.evals.yml --model openai/gpt-5-mini --yes --max-cost 0.50 --out results.json
```

| Ends with | |
| --- | --- |
| 0 | every model is right often enough, and no run has failed |
| 1 | one isn't, a run has failed, or a limit has ended it early |
| 2 | nothing has run: a mistake in the file, a tool or a model that isn't ready, or nobody could be asked whether prompts may leave this computer |
| 130 | it was stopped with Ctrl-C (143 by SIGTERM, 129 by SIGHUP) |

If one of your cases is right in seven of ten runs, and you can live with that, set `enough:`
to what you need. Otherwise the CI is red by chance now and then.

## The file

It is YAML or JSON. [Its schema](../src/circuitry/schema/evals.schema.json) is in the package.

| Key | | |
| --- | --- | --- |
| `of` | text, required | The orchestration, as a path from the folder of this file. |
| `cases` | list, required | See below. |
| `stand_ins` | mapping | Steps that don't run, and the value of each. It can be any value: text, a number, a list, a mapping. |
| `runs` | list | Steps that do run, although they can do something outside. An `ask` takes its default then: nobody is asked in an eval. |
| `until` | text | Each run ends after this step, as with `cof run --until`. In a loop, that is in its first pass. |
| `repeat` | number, 5 | How often each case runs, with each model. |
| `enough` | 0 to 1, 0.9 | The share of right answers that is good enough. |
| `models` | list | What `--model` takes. |

A case has:

| Key | | |
| --- | --- | --- |
| `name` | text, required | Its name in the table. |
| `expect` | text or list, required | The condition on the state, or several. |
| `inputs` | mapping | The inputs of the run. |
| `stand_ins` | mapping | Stand-ins for this case, which win over those of the file. |

**Steps** are named as they are in the document. If several have the same name, it stands for
all of them, and a path for one: `later.pay` is the step `pay` in the group `later`. The steps
of a used document are in the path of its `use`. The passes of a loop aren't in a path: a
stand-in is the value of the step in each pass. In the state, a step with a stand-in has
`meta.stand_in: true`.

If no prompt can run in what is measured, each case runs once: a second time would give the
same. Steps under `runs:` can end in another way each time, so with one of them, `repeat`
holds. (An `ask` takes the same default each time.)

### What only a run knows

Some steps can't be looked at before: those that a reflector plans, those that a tag brings into
an `inline:` document, and the parts of a prompt that a model splits up
(`runtime.complexity.decomposition`).

- If such a step can do something outside and has no stand-in, it doesn't begin, and the run
  counts as failed.
- Its prompts can go to any adapter. So the output names what only a run knows, and `cof eval`
  asks before it starts, as if prompts left this computer. A stand-in for the whole `use` or
  reflector makes that unnecessary.

The steps that stand in the text of an `inline:` document are known, also if there are tags
in it, as long as the text is YAML before those are filled in: put them in quotes.

## The command

`cof eval EVALS [OPTIONS]`

| Option | |
| --- | --- |
| `--model`, `-m` | A model to try, more than once to compare several. Instead of `models:`. |
| `--repeat` | How often each case runs. Instead of `repeat:`. |
| `--case` | Only the case with this name. More than once for several. |
| `--at-once` | How many runs at the same time. |
| `--yes`, `-y` | Don't ask before prompts leave this computer, or can leave it. |
| `--out`, `-o` | Write the results to a JSON file. |
| `--against` | Compare with such a file. It can be the same one as `--out`: it is read first. |
| `--json` | Print the results as JSON, and everything else on stderr. |
| `--max-time`, `--max-tokens`, `--max-cost` | Limits for all runs together. |
| `--config`, `-c` | The config, as for `cof run`. |
| `--skip-preflight` | Don't check first whether the models and tools are ready. |
| `--allow-capabilities` | As for `cof run`, for documents from a library that yours uses. |

Each run is an ordinary run of the document, with your config, its secrets and its limits. But
none of them leaves a trace: `cof run --last` doesn't know them, `runtime.persistence` doesn't
save them, and [recorders](recorders.md) don't hear of them.

The electricity runner and the Studio don't have this command yet.

## The results as JSON

`--out` writes what `--json` prints:

| Key | |
| --- | --- |
| `version` | 1 |
| `evals`, `of`, `until`, `repeat`, `enough` | What was asked for. |
| `ok` | Whether it was good enough, as the exit code says it. |
| `ended_early` | Why not all runs came to their end, or null. |
| `seconds` | How long all of it took. |
| `models` | For each model: `model`, `right`, `ended`, `failed`, `share`, `range`, `is_enough`, `tokens`, `seconds`, `cost_usd` and its `cases`. |
| `warnings` | What the runs had to say. |

`ended` are the runs that were right or wrong, so without those that failed. Each of the
`cases` has `name`, `right`, `ended`, `failed`, and `runs`. A run has `right` (null if it
failed), the `values` that the condition has read, by path, `error`, `tokens`, `seconds` and
`cost_usd`. `content` tells a case that you have changed from the one before.

Secrets are left out everywhere: inputs with a name such as `password` or `api_key`, and what
`runtime.secrets` takes from the environment.

[^range]: Wilson's interval for 95%. Its number of observations lies between that of the cases
    and that of the runs, by how much the shares of the cases differ. If all runs are right,
    or none, it is that of the cases.

[^fisher]: Fisher's exact test, at 5%.
