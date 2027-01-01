# Testing

You change a line in a prompt, and want to know whether the agent still works. At the end of this chapter you find out in two seconds, without a model. You can count how often a prompt is right, and see whether your change has made it better. Steps check their own results. And GitHub runs all of it for you when somebody changes the agent.

There are two different questions here, and they need different tests. Does the document do what you meant, with the right steps in the right order? That can be tested without a model, and the result is the same every time. Is what the model answers any good? For that you have to ask it, more than once.

## Read what would be sent

A *dry run* goes through a document without asking a model and without starting a tool:

```bash
cof run triage.yml --state runs/7.in.json -e repo=durations \
  --dry-run --out dry.json
jq -r '.. | .prompt_sent? // empty' dry.json
```

The second line prints every prompt as it would be sent. This is one of them:

```
Write short, plain sentences, without exclamation marks.
Promise nothing beyond what you are told to say.

Reply as the maintainer to whoever filed this issue
(it is a ).
Thank them, and say that somebody will look at it this
week. Two sentences.

Issue: 1h30m is refused
...
```

You see that the voice from `agent/voice.md` is in its place, and that the issue is there. You also see the limit of a dry run: "it is a ", and then nothing. No step has given a result, so whatever a prompt reads from another step is missing.

An `if` with a rule decides by those empty values. The agent's rule asks whether the issue is a bug. Nobody has said so, and the dry run goes to `else`. It never comes near `agent/bug.yml`. (An `if` that asks a model takes `then`, and a `while` that asks one makes no more passes than it has to.)

A dry run saves its state only where you ask it to, with `--out` as here. It isn't your last run afterwards: `--last` and `--resume last` still mean the real one.

So a dry run is for reading. It is quick, and it costs nothing. Use it when you have written a prompt, before you send it for the first time.

## Answers from a file

To see the other branch, somebody has to answer. The adapter `scripted` does. It takes the answers from a file, so there is no model and no network, and every run is the same:

```yaml
prime.facts:
  - text: '{"kind": "bug", "error": "invalid duration"}'
prime.drafts.title:
  - text: "1h30m is refused"
```

Each prompt is named by its path in the state, and gets a list of answers. The first call gets the first one, a second attempt the second one. A prompt that isn't in the file fails, and the message says its path. So you could write the file by running the document again and again, and adding what is missing.

But you have the answers already. Every run that you have kept is full of them. This program for `jq` takes them out of a state. Call it `replies.jq`:

```
# The answers of a run, as replies for the adapter "scripted".
[paths(type == "object" and .meta.prompt_sent?) as $path
  | getpath($path).value as $value
  | {
      key: ($path | join(".")),
      value: [{text: (
        if ($value | type) == "string" then $value
        else ($value | tojson) end)}]
    }]
| from_entries
```

```bash
mkdir -p tests
cp runs/7.in.json tests/1h30m.in.json
jq -f replies.jq runs/7.json > tests/1h30m.replies.json
```

(The answers from `agent/bug.yml` and `agent/repair.yml` are in the state because of `record_children: true`, from the last chapter.) The configuration `tests/config.json` says where the file is:

```json
{
  "runtime": {
    "adapters": {
      "scripted": {"replies_file": "tests/1h30m.replies.json"}
    }
  }
}
```

Now the agent works on issue 7 once more, as it did that day, with the same title, the same plan and the same code. But only the answers come from the file. The tools are real: `rg` searches, `git` makes the copy, and `pytest` runs the tests on the code that the model wrote back then. It takes two seconds instead of a minute.

## A test

To make a test of it, look at the result, and let the program end with an error if it isn't right. This is `test.sh`:

```bash
#!/bin/sh
# Run the agent with the answers of an old run, on a copy.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git clone --quiet durations "$work/durations"

cof run triage.yml --adapter scripted --config tests/config.json \
  --state tests/1h30m.in.json -e repo="$work/durations" \
  --out "$work/run.json" --quiet

jq --exit-status '
  (.prime.look.bug.value.failures | length) == 2
  and .prime.repair.value.passed
  and .prime.known.real.value == [103, 121]
  and (.prime.repair.attempts.iter_0.code.meta.prompt_sent
    | contains("Line 10"))
' "$work/run.json"
test ! -e "$work/agent-bench"
```

```bash
sh test.sh && echo "All is well"
```

It works on a clone of the repository in a new folder, which is deleted at the end. So the test leaves your repository alone, and you can run it while the agent is at work. Only `--last` and `--resume last` mean the test afterwards, since it was your last run. With `--exit-status`, `jq` ends with an error if its answer is `false`. The last line asks whether the agent has cleaned up.

What do you test? Not every value. If you compare the whole state, the test fails at every change, and soon nobody looks at it any more. Take what must be true whatever you change: two tests have failed, the repaired code passes, no copy is left.

**Test the questions, too.** This is easily forgotten. The answers come from the file, whatever was asked. We changed `{{input.plan}}` in `agent/repair.yml` to `{{input.plans}}`. A template says nothing about a path that doesn't exist, it leaves a gap. The model would have had to write the code without a plan. Here the good code came all the same, and all the tests passed. The line with `contains` is there for that. It looks into the prompt that was sent, for a piece of the plan.

One such test follows one way through the document. Write one for each way that matters to you: a question, a wish, a repair that fails three times. You needn't wait until a model makes a mistake. Take the file with the answers, and put bad code in the place of the good one.

You can also write down that a provider fails:

```yaml
prime.facts:
  - error: {kind: rate_limited}
  - text: '{"kind": "bug", "error": "invalid duration"}'
```

The first attempt then fails as if the provider were too busy. This is how you try `retries` and `on_error`, which otherwise only run on bad days. Other kinds are `timeout`, `connection` and `server_error`, which are worth another attempt, and `unauthorized`, `not_found` and `invalid_request`, which aren't.

## A step that checks itself

A test looks at the document before it is used. But some things only go wrong on the real issue, with nobody there. We gave the agent a repository without a single test. This is how it ended:

```
Run succeeded
...
Kind: bug
Error: invalid duration
...
```

There was a plan and no repair, and not a word about why. The tests hadn't passed, and none had failed either: `pytest` had found nothing to do. The agent had never thought of that.

With `expect`, a step says what must be true of its result:

```yaml
- type: use
  name: tests
  path: tests.yml
  expect: "value.passed || size(value.failures) > 0"
  inputs:
    folder: "{{{input.repo}}}/../agent-bench"
```

Either the tests pass, or at least one of them has a name. If neither is true, the step has failed, like a step whose program broke. The run stops and says where:

```
Error: prime.look: ... bench.tests: ... expect failed:
value.passed || size(value.failures) > 0
```

The rule is written in CEL, like that of an `if`. `value` and `meta` are those of the step itself, and `state` is the whole state. The result is in `meta.expect`. Everything from chapter 6 holds here, too. With `retries` the step is tried again, and with `on_error: skip` the run goes on without it.

Good rules are short, and ask for the least that the next step needs:

```
size(value) > 0
meta.exit_code < 100
value.contains('</html>')
```

A `tool` and a `use` can have an `expect`. A **prompt** can't. For the form of its answer it has a `prompt_type` and a `schema` (chapter 2). If you want to check more than the form, put the prompt into a document of its own, and the `expect` on the `use` that calls it.

That way, a model can be the judge as well. Remember the texts from chapter 14, and the reply that said "We will investigate" when the bug had been repaired:

```yaml
- type: use
  name: texts
  path: agent/texts.yml
  inputs:
    issue: {from: input.issue}
    change: {from: input.change}
  retries: {max_attempts: 2}
  expect:
    mode: model
    template: |
      Does this reply say that the bug has been repaired?

      {{value.reply}}
```

The question has to be one that is answered with yes or no, and yes means that all is well. It costs a prompt for each attempt, and the judge can be wrong. If a rule can decide it, take the rule.

**Repair what you can repair.** We gave the agent the issue "Weeks and days would be nice: 2w3d", with the list of 150 open issues. The small model named 24 that report the same. Two of them, 128 and 178, don't exist. An `expect` would have noticed, but what then? We asked six times, and got the same 24 numbers six times. And we don't want to lose the other 22. So here a step takes out what isn't on the list:

```yaml
- type: tool
  name: real
  provider: cel
  params:
    expr: >-
      state.prime.known.duplicates.value.same.filter(number,
        state.input.open.exists(issue,
          issue.startsWith(string(number) + ':')))
```

## Is the answer any good?

Now the second question. `facts` decides what the agent does, so it should know a bug from a question. How often is it right? Write down some issues for which you know the answer, the difficult ones too. We have twelve, in `cases.json`:

```json
[
  {
    "kind": "bug",
    "issue": "How can this be? 2h gives 120."
  },
  {
    "kind": "feature",
    "issue": "Weeks as a unit, please: 5w."
  },
  {
    "kind": "question",
    "issue": "Is there a reason why days are missing?"
  }
]
```

You don't want to run the whole agent for each of them. A profile switches off what isn't needed (chapter 11). This is `profiles/facts-only.yml`:

```yaml
inputs:
  repo: durations
effects:
  drafts: {enabled: false}
  known: {enabled: false}
  look: {enabled: false}
```

And `cases.sh` asks, compares and counts:

```bash
#!/bin/sh
# Ask for the kind of issues that we know, and count:
#   sh cases.sh --model molmo3:8b
set -eu
mkdir -p runs
right=0
total=$(jq length cases.json)
for n in $(seq 0 $((total - 1))); do
  jq ".[$n] | {issue}" cases.json > runs/case.json
  want=$(jq -r ".[$n].kind" cases.json)
  got=$(cof run triage.yml --profile facts-only --json \
    --state runs/case.json "$@" 2>> runs/cases.log |
    jq -r .prime.facts.value.kind)
  if [ "$got" = "$want" ]; then right=$((right + 1))
  else echo "$want, not $got: $(jq -r .issue runs/case.json)"; fi
done
echo "$right of $total"
```

```bash
sh cases.sh --model molmo3:8b
```

```
bug, not question: How can this be? 2h gives 120.
11 of 12
```

The larger model fell for the same one. We ran it three times with each of them, and it was 11 of 12 every time.

That can be better, we thought. The prompt never says what the three words mean. So we added it: a bug is when "the program does something wrong", a feature is something "that it can't do yet", and a question is when "somebody only wants to know something". It read much better than before. Then we counted:

```
bug, not question: How can this be? 2h gives 120.
feature, not bug: The error message only says invalid duration.
It should say which part it did not understand.
10 of 12
```

The old mistake was still there, and there was a new one, in all of three runs. The larger model had 11, 12 and 11. So we took it out again. Without the twelve issues, we would have kept it and believed that we had made something better.

Before you count, you may want to see what a changed prompt does to one issue. For that, the agent can stay as it is. Copy `triage.yml` to `runs/try.yml`, change the prompt in the copy, and run it in place of the document:

```bash
cof run runs/try.yml --as triage.yml --state runs/7.json \
  --from prime.facts --until prime.facts --force \
  --out runs/try.json
```

`--as` takes the text from the copy, and everything else from where `triage.yml` is, so the paths in it still fit. `--from` and `--until` run only `facts`, with everything before it from run 7. `--force` is there because the text isn't the one of that run.

Twelve cases are few, but far more than none. Whenever the agent is wrong about a real issue, add that one. And run the cases more than once before you believe a small difference, as we did. The larger model didn't give the same answers every time.

## On every change

`cof check` and `test.sh` need no model and no key. So a computer can run them whenever somebody changes the agent. On GitHub, this file does it. It goes to `.github/workflows/agent.yml` in the repository with your documents:

```yaml
name: agent
on: [push, pull_request]
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
    - uses: actions/checkout@v4
    - uses: actions/checkout@v4
      with:
        repository: you/durations
        path: durations
    - run: |
        sudo apt-get install -y ripgrep
        pipx install pytest
        curl -fsSL -o install.sh \
          https://circuitry.studio/install.sh
        sh install.sh
    - run: |
        for file in triage.yml agent/*.yml
        do cof check "$file"
        done
        sh test.sh
```

The second `checkout` gets the repository that the agent works on in the test. `cof check` looks at one document at a time, so the loop gives it all of them. Its exit code is 1 if a document isn't valid, and then the change gets a red cross.

The cases with a real model don't belong here. They cost money, take time, and aren't the same every time. Run them yourself when you change a prompt or a model.

## The agent so far

Two things are new in the documents. In `agent/bug.yml`, `tests` has an `expect`, and the run stops if there is nothing to test. In the agent itself, `real` takes out the duplicates that don't exist. It is [`examples/18-testing.yml`](examples/18-testing.yml).

And the agent has its tests: [`test.sh`](examples/test.sh) with the folder [`tests`](examples/tests/1h30m.replies.json), [`replies.jq`](examples/replies.jq), and [`cases.sh`](examples/cases.sh) with its twelve [cases](examples/cases.json).

## What goes wrong

**The test uses a real model.** A step that names its own adapter keeps it, also with `--adapter scripted`, and so does one that a profile sends elsewhere. Run tests without a profile, and look for a `provider` in your documents.

**The tools are real, also in a test.** If the document opens an issue, the test does so as well. Give it a repository that may be changed, as here the clone. For programs that send something out, put a small script with the same name first on the `PATH`.

**`expect` in the wrong place.** On a `prompt`, it does nothing, and `cof check` warns you:

```yaml
# ⚠ a prompt has no `expect`
- type: prompt
  name: title
  expect: "size(value) < 80"
  template: |
    Write a title for this issue, at most eight words.

    Issue: {{input.issue}}
```

**A rule that is too strict.** `expect: "value == 'Bug'"` fails for `bug.` with a period. Every failed check costs another attempt or the whole run, so ask only for what the next step can't do without.

**The answers are old.** If you change a prompt, the file still has the answers to the old one. The test then says that the steps are right, and nothing about the new prompt. Take the answers from a new run from time to time.

## In short

- `--dry-run` shows the prompts without sending them. What comes from other steps is missing in them.
- `--adapter scripted` runs a document with answers from a file. An old run is the best source for that file.
- Test what must always be true, and look into the prompts, not only at the results.
- `expect` lets a tool or a `use` check its own result, and a failed check is a failed step.
- Whether a prompt is good, you find out by counting. Keep a list of cases with the right answers.
