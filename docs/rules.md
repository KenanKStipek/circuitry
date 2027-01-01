# Rules: what must always or never happen

An orchestration can let a model decide what happens next, or a person, or what a
program answers. Some things must hold all the same: money only goes out after
somebody has approved it, a lock is always released, a customer always gets a reply.

Write them under `rules:`, and `cof check` proves them. It goes through every way that
the document leaves open, without running anything and without asking a model. If a
rule can be broken, it shows by which way, and `cof run` doesn't start the document.

```yaml
effects:
  - name: leaving
    type: if
    if: {mode: model, template: "Does this customer say that they will leave us?\n\n{{input.mail}}"}
    then:
      - {name: pay, type: tool, provider: shell, params: {command: pay, allowed_commands: [pay]}}
    else:
      - {name: approve, type: tool, provider: ask, params: {question: "Refund?", options: [refund, refuse]}}
      - type: if
        if: {mode: cel, expr: "state.prime.leaving.approve.value == 'refund'"}
        then:
          - {name: pay, type: tool, provider: shell, params: {command: pay, allowed_commands: [pay]}}
  - {name: reply, type: prompt, template: "Write a short, friendly reply to this customer.\n\n{{input.mail}}"}
rules:
  - {step: pay, only_after: approve, when: "value == 'refund'"}
  - {step: pay, at_most: 1}
  - {step: reply, always: true}
```

```text
$ cof check refund.yml
Invalid
 - refund.yml:15: this rule can be broken: pay runs only after approve (value == 'refund')
    leaving      the model says yes
    leaving.pay  runs, and approve hasn't ended before
 - refund.yml:17: this rule can be broken: reply always runs
    leaving  the question fails
    the end  reply never ran
```

Two mistakes that a few trial runs don't show. The first is in the order of the steps:
when the customer wants to leave, nobody is asked. For the second, put `reply` under
`finally:`, which also runs after a failure. With both put right:

```text
Valid
All 3 rules hold, whatever the models say.
 - reply always runs, unless somebody stops the run
```

`cof run learn/rules` is a small example to try, without a model.

## The four rules

Each entry has a `step`, and one of these:

| | |
| --- | --- |
| `only_after: <step>` | It runs only after that step has ended without an error. With `when:`, a CEL condition on `value`, only if its last result was so. |
| `at_most: <n>` | It runs at most so often in a run; `0` means never. Each attempt of `retries` counts: what it does outside, it can have done each time. |
| `always: true` | It has run whenever the run ends, also after a failure. |
| `always_after: <step>` | Whenever that step has run, or has failed, this one runs after it. |

"Has run" means that the step has begun. It can still fail: no document can make a
step succeed.

**A name** such as `pay` stands for every step of that name, also under `finally:` and
in the documents that this one uses, so that none is overlooked. **A path** such as
`leaving.pay` stands for one. It begins below the document, without `prime.`, and the
passes of a loop aren't in it: `fix.patch`, not `fix.iter_0.patch`. A name that no step
has is an error.

The rules of a document are about one run of it. A document that is used by another
one has its own rules, and they are proven for it alone.

## What counts as possible

What nobody can know before the run could be anything:

- A model says yes or no. A person picks any of the `options`. A program or a question
  can fail, and so can a template or a condition.
- A loop makes any number of passes, up to `max_iterations`. `retries` makes any number
  of attempts, up to `max_attempts`.
- The branches of a `flow: tree`, and the passes of a loop that run at the same time, run
  in any order, as far as `max_concurrency` allows it.
- A step that `enabled: false` switches off in the profile of a run doesn't run.

What `stop_on_error`, `on_error`, `finally:` and `break` do is taken as the run does it.

### Conditions

A condition that compares the `value` of a step, or a field in it, with a fixed text,
number or `true`/`false` is followed: `state.prime.approve.value == 'refund'`, also with
`!=`, `&&`, `||` and `!`. So the step behind that condition runs only after a refund.

Any other condition counts as "either way", such as `size(state.prime.list.value) > 3`
or one about `meta`. **So a rule can be called broken by a way that never happens:**

```text
 - deploy.yml:9: this rule can be broken: deploy runs only after check
    check   fails
    if      the condition is true
    deploy  runs, and check has failed
```

Here the condition is `state.prime.check.meta.exit_code == 0`, which can't be true after
a failure. Say it in a way that can be followed: let the failure end the run (leave
out `on_error`), or compare a `value`.

## What can't be proven

A rule is never said to hold if that isn't certain. Where nobody can tell before the
run, `cof check` has a warning with the reason, and the document can still run:

```text
Warning: plan.yml:7: this rule can't be proven: pay runs at most once (plan: a model writes its steps during the run)
```

- **Steps that a model writes**, in a `reflector`: one of them could have that name. A rule
  with a path outside of the `reflector` can still be proven.
- **A document that is only known during the run**, such as an `inline:` text with a
  `{{tag}}` in it.
- **Too many ways.** All rules of a document together have 10 seconds. What often
  takes long is a large `flow: tree` with both steps of the rule in every branch.

## What a rule doesn't promise

- **If somebody stops the run** (Ctrl-C, `--max-time`, `runtime.limits`), only the
  `finally:` of what has begun still runs. That isn't counted as breaking a rule, but
  `cof check` names each rule that holds only `unless somebody stops the run`. To make
  `always_after` hold then, too, put the step in the `finally:` of the same `dynamic`.
- **If the run is killed**, or the computer goes off, nothing runs any more, `finally:`
  neither.
- **A run that goes on** with `--resume` is another run. A step that was cut off in the
  middle begins again, so `at_most: 1` can't say that its work was done only once. And
  `--from`, `--set` and `--state` start with values that no step has given.
- **Whether an answer is good.** That a step always runs says nothing about what it
  writes.
- **What a step does.** `pay` is a name. A `shell` step of another name can run the same
  program.

## In a program

`cof check --json` has the key `rules`, if there are any, in the order of the document:

```json
"rules": [
  {"rule": "pay runs at most once", "line": 16, "result": "holds", "unless_stopped": false},
  {"rule": "reply always runs", "line": 17, "result": "broken"}
]
```

`result` is `holds`, `broken` or `undecided`. Under `problems`, a rule that can be broken has
the code `broken-rule`, and its `way` as a list: `{"step": "leaving", "what": "the question
fails"}`. One that can't be proven is a warning with the code `undecided-rule`. See
[Problems as data](./orchestration-reference.md#problems-as-data).

electricity reads `rules:` and refuses one that isn't a rule or that names no step. It
doesn't prove them, and a run says so once: use `cof check` before.
