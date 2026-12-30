# Errors

Programs are missing, networks fail, models answer something else. At the end of this chapter you decide what a run does then: stop, go on without the step, ask again, or ask somebody else. And whatever happens, it cleans up after itself.

## When a step fails

The agent could learn something from other issues about the same error. GitHub's `gh` can search for them, so this goes beside the other two tools in `context`:

```yaml
- type: tool
  name: related
  provider: gh
  params:
    args:
      - issue
      - list
      - --state=all
      - --search
      - {from: prime.facts.value.error}
    cwd: {from: input.repo}
```

Run the agent in our small repository, which isn't on GitHub:

```
Run failed
Error: prime.context: context.related: /usr/bin/gh failed
(exit 1): no git remotes found
State written: run.json
```

A step that fails stops the run. The step after `context` never started, because it might have needed what is missing now.

The message is made of names, from the outside to the inside: in `prime.context`, the step `context.related` failed, and `gh` said why. What was finished before is not lost. With `--out`, the state is saved for a failed run as well, with the facts, the drafts, and what `search` found. Each step that went wrong has the reason in `meta.error`. Chapter 17 shows how to go on from there without paying for the first steps again.

`cof run` itself ends with the exit code 1, so that a script notices.

## Going on without it

Related issues are nice to have. The plan can do without them. Say so on the step:

```yaml
- type: tool
  name: related
  provider: gh
  on_error: skip
  params:
    args: [issue, list, --search, "{{{prime.facts.value.error}}}"]
    cwd: {from: input.repo}
```

| `on_error` | The run |
| --- | --- |
| `fail` | stops here; this is what you get if you write nothing |
| `skip` | goes on; the step has an empty value |
| `continue` | does the same, except for an `if` (chapter 7) |

The error is still written down. Nothing in a run fails silently: `prime.context.related.value` is empty, and `prime.context.related.meta.error` says "no git remotes found".

Now a later step has to live with the gap. In a template, a section takes care of it, as in chapter 4:

```
{{#prime.context.related.value}}
Other issues with this error:
{{prime.context.related.value}}
{{/prime.context.related.value}}
```

A group can have an `on_error`, too. It then covers everything inside: if one of the steps fails, the group is given up, and the run goes on after it.

When is `skip` right? Ask what the next step would do with nothing. A plan without related issues is still a plan. A plan without the code is a guess, so `search` has no `on_error`, and shouldn't get one.

## Asking again

Some errors pass. A provider is busy for a second, a connection drops. `retries` tries the same step again:

```yaml
- type: prompt
  name: title
  retries:
    max_attempts: 3
    backoff_ms: 500
  template: |
    Write a title for this issue, at most eight words.
    Reply with the title only.

    Issue: {{input.issue}}
```

That is three attempts in all. `backoff_ms` is the longest wait before the second one, here half a second. That limit doubles each time, up to a minute, and the wait is a random time below it, so that many steps that failed together don't all come back together. If the provider says how long to wait, Circuitry waits that long, but never more than a minute.

Not everything is tried again. It depends on whether it could help:

| Step | Tried again | Given up at once |
| --- | --- | --- |
| `prompt` | provider busy or broken, no connection, time is up, answer in the wrong form | wrong key, unknown model, request refused |
| `http`, `web_fetch`, `webhook`, `linear`, `systemone` | busy (429), too slow (408), broken (500 and above), no answer | every other status, such as 404 |
| every other tool, `web_search` too | every failure, even a wrong key | |

`meta.retries_used` says how many more attempts it took, and `meta.attempts` has every attempt with its error. The tokens of all attempts count.

Be careful with steps that change something. If a step opens an issue, and the connection drops after GitHub has opened it and before the answer arrives, a second attempt opens a second one.

## Asking somebody else

Remember the prompt from chapter 2 that wanted JSON, and got an essay. We gave it three attempts. It got the same essay three times, paid for three times. Asking the same model the same question again helps against bad luck, not against a bad question.

If the question is good and the model is too small for it, name another one:

```yaml
- type: prompt
  name: has_version
  prompt_type: boolean
  provider_fallbacks: ["ollama:qwen4"]
  messages:
    - role: system
      content: "You check bug reports. You answer only yes or no."
    - role: user
      content: |
        Does this issue say which version was used?

        {{input.issue}}
```

The small model explained at length that no version was named, but never said no. So Circuitry asked the second one:

```yaml
has_version:
  value: false
  meta:
    model: qwen4
    fallback_recovered: true
    fallback_attempts:
      - model: molmo3:8b
        status: decode_failed
        raw_reply: "The issue you're referring to doesn't ..."
      - model: qwen4
        status: succeeded
```

An entry in `provider_fallbacks` is an adapter, or an adapter and a model with a colon between them. `ollama` alone means the model that the run uses anyway. They are tried in order, when a provider can't be reached as well as when an answer has the wrong form. Only when all of them have failed does `retries` begin another round.

`meta.model` is always the one that answered in the end.

## Time limits

A test can hang, and a model can think for an hour. `timeout_ms` says how long one attempt may take, in thousandths of a second:

```yaml
- type: tool
  name: tests
  provider: pytest
  timeout_ms: 120000
  params:
    args: [-q]
    cwd: {from: input.repo}
```

After two minutes the program is stopped, and the step has failed, with everything that this means: `retries` if there are any, then `on_error`.

A tool without a `timeout_ms` gets five minutes. A prompt needs none: its answer may take as long as it likes while the model is writing, and the step fails only when nothing comes for minutes. A `timeout_ms` there limits the whole answer. How long is too long for your computer, the configuration says (chapter 11), and a `timeout_ms` can only make that shorter.

If the limit depends on the task, it can come from the state: `timeout_ms: {from: input.limit, default: 120000}`.

## Cleaning up

So far the agent has only read. Now it should run the tests, and later it will change code. Neither should happen in the folder where you are working. Git can put a second copy of a repository beside the first, a *worktree*. The agent makes one, works there, and removes it.

It has to remove it every time. If the tests can't run, or you lose patience and press Ctrl-C, the copy must go as well. That is what `finally` is for:

```yaml
- type: dynamic
  name: bench
  effects:
    - type: tool
      name: checkout
      provider: git
      params:
        args: [worktree, add, --detach, ../agent-bench]
        cwd: {from: input.repo}

    - type: tool
      name: tests
      provider: pytest
      timeout_ms: 120000
      params:
        args: [-q, --tb=line]
        cwd: "{{{input.repo}}}/../agent-bench"
        allow_nonzero: true
  finally:
    - type: tool
      name: clean_up
      provider: git
      params:
        args: [worktree, remove, --force, ../agent-bench]
        cwd: {from: input.repo}
```

A group can have a `finally`, and so can the whole document, at its top. The steps in it run after the others, one by one: when all went well, when one failed, and when the run is interrupted. We stopped a run with Ctrl-C in the middle of `bench`. `clean_up` ran, the copy was gone, and only then did `cof` end.

A second Ctrl-C doesn't wait for that. Use it if the cleaning up itself hangs, and expect to tidy up by hand.

If cleaning up fails after something else has, you get both messages, and the first problem stays the first. If only the cleaning up fails, the run has failed, because something is still lying around that shouldn't. When that is no harm, give the step an `on_error: skip`.

Some things that need cleaning up are programs that keep running, a small web server for instance. The tool `service` starts one, waits until it answers, and stops it again in a `finally`. The [page about it](../plugins/service.md) has an example.

## Before anything runs

The cheapest error is the one that comes before the first step. `cof run` checks two things at the start.

The first is the document. A misspelled key, a step without a name, a template with a brace too few, two steps with the same name, a tool without a parameter that it needs: the run doesn't begin.

The second is everything that the document will need. A program that isn't installed or a key that isn't set would otherwise stop you after ten minutes of work. `cof check` looks at both, too, without a run:

```
Invalid
 - adapter:anthropic: not ready — missing
   ['env:ANTHROPIC_API_KEY'] — adapter 'anthropic' unavailable;
   required by effects ['polish']
```

If every step that needs what is missing has `on_error: skip`, this is a warning, and the run begins. After all, you have said that it can do without. So the agent runs without `gh` on your computer, too: `related` fails, its `meta.error` says why, and the rest goes on.

## The agent so far

Three things are new. `related` looks for other issues, and may fail. `bench` runs the tests in a copy, and leaves nothing behind. And `plan` reads what both have found:

```
What the tests say:
{{prime.bench.tests.value}}
```

For our repository, that is:

```
FAILED test_durations.py::test_hours_and_minutes -
ValueError: invalid duration
FAILED test_durations.py::test_minutes_and_seconds -
ValueError: invalid duration
2 failed, 2 passed in 0.01s
```

The step `tests` itself has succeeded. It had to find out what the tests say, and it did. The whole document is [`examples/06-errors.yml`](examples/06-errors.yml). Run it as before, and look at the folder afterwards. There is no `agent-bench` in it.

The `pytest` that runs is the first one on your `PATH`. If your project's tests need the project's own, name it in the configuration:

```json
{
  "runtime": {
    "plugins": {
      "pytest": {"binary": "~/src/durations/.venv/bin/pytest"}
    }
  }
}
```

The agent can look around now, and it survives what goes wrong. But it does the same things in the same order for every issue, whether it is a bug, a wish or a question. That ends in the next chapter.

## What goes wrong

**`skip` on everything.** A run in which every step may fail is always green, and tells you nothing. Skip what the rest can do without, and let the rest fail.

**A question about a skipped step.** The value is empty, and as in chapter 4, a condition that depends on something empty is a no: `value == ''` as well as `value != ''`. Only `value == null` is a yes after a skip, and it doesn't say why there is nothing. So ask for the value that you need, or for the error:

```
size(state.prime.context.related.value) > 0
state.prime.context.related.meta.error != null
```

The first is a yes if there are related issues, the second if the step has failed.

**`on_error` in the place of `finally`.** This works, and is still wrong:

```yaml
# ✗ at run time: green, although nothing was tested
- type: tool
  name: tests
  provider: pytest
  on_error: continue
  params:
    args: [-q]
    cwd: ../agent-bench

- type: tool
  name: clean_up
  provider: git
  params:
    args: [worktree, remove, --force, ../agent-bench]
    cwd: {from: input.repo}
```

The author wanted `clean_up` to run in any case. What the document says is that it doesn't matter whether the tests could run. And Ctrl-C still leaves the copy behind.

**The right form isn't the right answer.** Nothing in this chapter notices when a step succeeds and its result is nonsense. A step can check its own result with `expect`, and a failed check counts as a failed attempt. Chapter 18 shows how.

## In short

- A failed step stops the run, and the state says where and why. `on_error: skip` goes on without it.
- `retries` asks again, for errors that pass. `provider_fallbacks` asks another model.
- `timeout_ms` limits one attempt.
- `finally` cleans up, whatever happened.
- `cof check` finds what can be found before the run.
