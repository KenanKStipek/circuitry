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

Rules are worth more in a larger orchestration, where nobody has all ways in mind. The
[agent of the guidebook](./guidebook/examples/issue-to-pr/agent.yml) goes from an issue to a
pull request, with questions, a loop that repairs, and three more documents. These three
rules hold for it, whatever the models say:

```yaml
rules:
  - {step: push, only_after: go, when: "value == 'open'"}
  - {step: push, only_after: repair, when: "value.passed == true"}
  - {step: clean_up, always_after: checkout}
```

Nothing is pushed unless somebody has said so, nothing is pushed whose tests failed, and what
was checked out is cleaned up, even if somebody stops the run.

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
one has its own rules, and they are proven for it alone. So are those of a document
that is written in its step, with `inline:`.

## What counts as possible

What nobody can know before the run could be anything:

- A model says yes or no. A person picks any of the `options`. A program or a question
  can fail, and so can a template or a condition.
- A loop makes any number of passes, up to `max_iterations`. In the document of a `use`, one over
  a list that is written in its `inputs`, or is a default, makes as many as that has.
- `retries` makes any number of attempts, up to `max_attempts`. A prompt without `retries` is
  tried as often as `runtime.default_prompt_retries` in your settings says, once if it isn't
  there.
- The branches of a `flow: tree`, and the passes of a loop that run at the same time, run
  in any order, as far as `max_concurrency` allows it.
- A step that `enabled: false` switches off in the profile of a run doesn't run.

What `stop_on_error`, `on_error`, `finally:` and `break` do is taken as the run does it.

### Conditions

A condition in an `if`, a `while`, an `expect` or a `when` is followed: what it asks about one
value has one answer, for as long as the value stays the same. So the step behind
`if: state.prime.approve.value == 'refund'` runs only after a refund, and two steps behind the
same question about an input run both, or none of them does.

| What is asked | |
| --- | --- |
| The `value` of a step, or a field in it | `state.prime.review.value.score >= 0.8` |
| An input | `state.input.amount > 100` |
| What a loop goes through | `state.order.total > 100`, with `as: order` |
| How a step went | `state.prime.tests.meta.error == null`, or `state.prime.tests.meta.exit_code == 0` for a program |

These are followed to the end, also with `&&`, `||` and `!` between them:

- `==`, `!=` and `in` with what is written there: `value in ['a', 'b']`
- `<`, `<=`, `>` and `>=` with a number: `value >= 0.8`
- `size()` with a number, `has()`, and a value by itself: `state.prime.review.value.passed`

How many passes a loop over a list has is such a question, too. Two loops over `input.orders`
have the same number of them, and behind `size(state.input.orders) > 0` there is at least one.

So `value >= 0.8` in the `expect` of a step is enough for a rule `when: "value > 0.5"`.
What a step can give is taken into account, too: the `type`, the `options` and the limits of a
question, also in a form; yes or no for `prompt_type: boolean`; the types, the limits and each
`enum` in the `schema` of a prompt; the `outputs` of a `use`. A step that only passes a value on,
such as a `yield` with `{{prime.approve.value}}`, gives what that one can.

An `expect` can ask about another step: behind `expect: "state.prime.approve.value == 'yes'"`
the run only goes on after a yes. A question can also have a step of its own, with the tool `cel`.
With `expr: "state.prime.approve.value == 'yes'"` in the step `ok`, `if: state.prime.ok.value` asks
the same as that expression in the `if` itself.

With any other question, such as `value.startsWith('ok')` or `value.matches('^[0-9]+$')`, the
check knows that the same one has the same answer. It doesn't know which answers go together:
that nothing begins with `ok` and with `no`, for example.

Other questions can go either way:

- One that compares two values with each other.
- One about what a step makes of another value: `json`, `math`, `regex`, a `yield` with more in its
  template than one tag, and `cel` with an expression that gives more than true or false, such as a number.
- One about what else is in the `meta` of a step, such as `meta.stdout`.
- One about what the run itself decides: which pass it is (`state.iter`), which branch an `if` has
  chosen (`value.branch`), how a loop has ended or what it has collected
  (`value.termination`, `value.collected`), the pass before (`prev`), and a step in a document that a
  `use` runs (give it `outputs`, and let the question and the rule be about the `use`). The passes of a loop
  over such a list count as one, too.

The check knows what they go back to, also over several steps, but not which value gives which.
If a rule could only be broken by two answers that may not go together, or by one that may not
be there, it isn't called broken. It can't be proven then, and the warning has the way:

```text
Warning: deploy.yml:9: this rule can't be proven: deploy runs only after tests (value.contains('passed')) (nobody can say before a run whether this can happen):
    tests   gives "another text"
    passed  gives "another text"
    if      the condition is true
    deploy  runs, and the last result of tests wasn't so
```

Here the step `passed` looks for that word with `regex`, and `if: state.prime.passed.value != null`
asks whether it has found it. Ask about the value itself, and the rule holds:
`if: "state.prime.tests.value.contains('passed')"`.

An `if` takes more than `true` for true: every text but an empty one, every number but 0, also
`"false"` and `"no"`. So with `if: state.prime.check.value`, a rule `when: "value == true"` can
be broken, and the way says by which value. Ask `== true` in both, or let nothing else be said, with
`prompt_type: boolean` for a prompt, or `type: boolean` in its `schema` or in the question to a person.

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
- **A condition that nobody can answer before**, as above. The warning shows the shortest way on
  which the rule could be broken. If that can't happen, there can still be another one.
- **Too many ways.** All rules of a document together have 10 seconds. What often
  takes long is a large `flow: tree` with both steps of the rule in every branch.

## What a rule doesn't promise

- **If the run is stopped** (Ctrl-C, `--max-time`, `runtime.limits`), or ends early with
  `--until`, only the `finally:` of what has begun still runs. That isn't counted as breaking a rule, but
  `cof check` names each rule that holds only `unless somebody stops the run`. To make
  `always_after` hold then, too, put the step in the `finally:` of the same `dynamic`.
- **If the run is killed**, or the computer goes off, nothing runs any more, `finally:`
  neither. A second Ctrl-C does the same: it ends the run at once.
- **A run that goes on** with `--resume` is another run. A step that was cut off in the
  middle begins again, so `at_most: 1` can't say that its work was done only once. And
  `--from`, `--set` and `--state` start with values that no step has given.
- **How often something is sent.** `at_most` counts the attempts of a step, and not what one
  attempt does by itself: a prompt with `provider_fallbacks` asks the next provider, one that
  is [split](./complexity-config.md#splitting) asks once for each part, `webhook` sends again
  as its own `retries` in `params` say, `s3` up to twice after an error, and an `agent` is asked
  again if its result isn't right.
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
