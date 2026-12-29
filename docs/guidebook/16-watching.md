# Watching a run

The agent works for a minute, and with a larger repository for ten. At the end of this chapter you can see what it is doing in that time, from the same terminal or from another one. The document tells you in its own words how far it is, you know what a run has cost, and every run leaves a line in a place where you find it later.

## A message from the document

A `report` says something to whoever is watching. That is all it does:

```yaml
name: "{{input.issue}}"

effects:
  - type: prompt
    name: kind
    template: |
      Is this issue a bug, a feature or a question?
      Answer with the one word, nothing else.

      Issue: {{input.issue}}

  - type: report
    message: "It is a {{prime.kind.value}}."
```

It asks no model, and it can't make a run fail. `message` is a template like that of a prompt. The agent gets four reports. The first comes after `facts`, and these are the others, around the repair:

```yaml
- type: if
  if:
    mode: cel
    expr: >-
      size(state.prime.look.bug.value.failures) > 0
      && size(state.prime.look.bug.value.file) > 0
  then:
    - type: report
      message: "Some tests fail. Trying to repair the code."
      data:
        failures: {from: prime.look.bug.value.failures}

    - type: use
      name: repair
      path: agent/repair.yml
      inputs:
        repo: {from: input.repo}
        file: {from: prime.look.bug.value.file}
        plan: {from: prime.look.bug.value.plan}
        report: {from: prime.look.bug.value.report}

    - type: if
      if:
        mode: cel
        expr: "state.prime.repair.value.passed == true"
      then:
        - type: report
          message: "The tests pass now."
      else:
        - type: report
          level: warning
          message: >-
            The tests still fail after three attempts:
            {{prime.drafts.title.value}}
```

While the agent runs, the messages appear on your terminal, one after the other:

```bash
cof run triage.yml --state runs/7.in.json --profile laptop
```

```
▸ It is a bug.
▸ Some tests fail. Trying to repair the code.
▸ The tests pass now.
```

`data` has values that belong to the message. They aren't printed here, but they are in the records that this chapter comes to. `level: warning` marks a message that somebody should look at. You will need that when you no longer watch every run.

The last report also repairs something that chapter 15 complained about: a run "succeeds" even if the bug is still there. Now it says so.

The terminal is for people, so reports aren't printed with `--quiet`, `--json` or `--tail`, and not when the output goes to a program or a file. The script `issue.sh` has `--quiet` in it. The records have the reports in any case.

## A name for the run

When three runs go on at the same time, you want to know which is which. `name` at the top of a document is a template for that. It can only read the inputs, because it is filled in before the first step. The agent takes the text of the issue. Circuitry makes one line of it and keeps the first 64 characters, so what remains is mostly the title:

```
1h30m is refused parse_duration fails on 1h30m with ValueError:
```

This is the *label* of the run. If you know a better one, say it when you start the run. It wins over the name in the document:

```bash
sh issue.sh 7 --profile laptop --label "issue 7"
```

A step can have a `label` too, and that is most useful for a loop. The programs that show a run call a pass by its number, 0 and 1. With a label, each pass has a name of its own:

```yaml
- type: loop
  name: reasons
  each:
    in: prime.bench.tests.value.failures
    as: test
  label: "{{test}}"
  flow: tree
  body:
    - type: prompt
      name: reason
      template: |
        Why does the test {{test}} fail?
        One sentence: what does the code do wrong?
```

A label changes nothing in the run. It ends up in every record of it, so don't put a secret in it.

## Every step, on the terminal

`--verbose` prints a line when a step begins and another when it ends, with its model, its time and its tokens. A pass has its number in brackets. This is a small part of what it prints:

```
✓ ◆ reason [0] ollama · qwen4 @ localhost
    | 5.58s | ↑468 ↓147 tok
✓ ◆ reason [1] ollama · qwen4 @ localhost
    | 9.68s | ↑468 ↓102 tok
...
✓ ◆ code [0] ollama · qwen4 @ localhost
    | 6.50s | ↑687 ↓165 tok
```

It is the quickest way to find out where the time goes. If a step went to another provider than you thought, you see that here as well, and the one that failed before it.

## From another terminal

What `--verbose` prints is gone when you close the window. Two options write the same into files, while the run goes on:

```bash
mkdir -p live
sh issue.sh 7 --profile laptop \
  --live-state live/state.live.json --events live/events.jsonl
```

**`--live-state`** is the state so far. The file has the same form as the one from `--out`, and is written again at most twice a second. Any program can read it at any time, because the old file is replaced by a complete new one:

```bash
jq -r .prime.look.bug.plan.value live/state.live.json
```

**`--events`** is a list of what happened, in the order in which it happened. Each line is one JSON object:

```
{"seq":2,"ev":"start","id":1,"path":"prime.facts", ...}
{"seq":4,"ev":"end","id":1,"path":"prime.facts","ok":true,
 "ms":747,"tokens_sent":107,"tokens_received":13, ...}
{"seq":5,"ev":"report","level":"info","message":"It is a bug.",
 "data":{"error":"invalid duration"}, ...}
{"seq":31,"ev":"decision","path":"prime.look","kind":"if",
 "branch":"then","values":{"state.prime.facts.value.kind":
 "bug", ...}, ...}
```

(We have put some of the lines on two and left out a few fields.) `start` and `end` belong to a step. `report` is yours. `decision` says which way an `if` or a `while` went, and which values it had read, so you don't have to work out later why the agent did what it did. The last line is `run_end`, with `ok` and the error if there was one. If it is missing and the program is gone, the run was killed.

The state answers "What is there?", and the events answer "What happened, and when?". The [reference](../orchestration-reference.md#watching-a-run-cof-run---events) lists every kind of event with its fields.

## osi

You don't have to read these files yourself. `osi` is a program that shows a run in the terminal. It is a preview, and a program of its own: a single file for macOS and Linux, on the [page with the releases](https://github.com/KenanKStipek/circuitry/releases). Give it the folder with the two files. They must have the names from above:

```bash
osi watch live --plan triage.yml
```

![osi in a terminal while the agent repairs the code. Four of six phases are done. In the phase repair, two steps are done, and the first of at most three attempts waits for the model.](../assets/guidebook/osi-flow.svg)

This screen is called Flow. At the top is the whole run, with one mark for each step of the document: four are done, one is running, and `summary` is still ahead. Below is what goes on in the running one. The loop `attempts` is in its first pass of at most three, and its prompt `code` has been waiting for the model for almost seven seconds. After it come `save`, and further down `diff` and `clean_up`. Because of `--plan`, `osi` knows the document and can show what hasn't happened yet.

There are four screens, and a number is the key for each:

| Key | Screen | The question it answers |
| --- | ------ | ------------------------ |
| `0` | Tape | What has happened, step by step? |
| `1` | Signal | Which part of the run uses the tokens? |
| `2` | Flow | Where is it now, and what is ahead? |
| `3` | Store | What has each step left in the state? |

The arrow keys choose a step, and Enter opens it: the prompt that was sent, the answer, the error. That works while the run goes on, so you can read the plan while the agent is already at work on it. `t` on the Flow shows the run along a line of time. `?` lists the keys of a screen.

`q` ends `osi`, and Ctrl-C does too. The run that you were watching goes on. That is different if `osi` has started the run itself. It takes `-e`, `--state`, `--profile` and `--config`, as `cof run` does:

```bash
osi triage.yml --state runs/7.in.json -e repo=durations \
  --profile laptop
```

Then the run belongs to `osi`: `q` asks whether to stop it, and Ctrl-C stops it at once. `osi` alone shows all runs on your computer that it can find.

After three finished runs of the same document, it also knows how long each step usually takes, and says when the run will be over. The [page about osi](../../oscilloscope/README.md) describes everything on the screens.

## Circuitry Studio

If you'd rather have a window than a terminal, there is Circuitry Studio, an app for macOS, Windows and Linux. It is a preview, too. You write a document in it, run it, and watch the run. Its screen Flow draws the document as it is: a loop goes back to its beginning, and a branch that wasn't taken is there, but pale.

What a terminal has no room for is the reason. Click on a decision, and you see what was asked, what the model had read each time, what it said, and what would have happened if it had said something else. The figure shows it for a loop that writes a patch and has it reviewed. After each pass, a model is asked whether the review wants a change.

![The pane Decision in Circuitry Studio. The question was asked after each of three passes. Twice the answer was yes, with the review that led to it, and the third time no. Below it says what a yes would have led to: a fourth pass of at most five.](../assets/guidebook/studio-why.png)

The Studio also lists the runs that `osi` finds, and you can look at them in the same way. Its packages come with the releases after 0.3.0. [Its page](../studio.md) says how to install it, and what your system will ask you before the first start.

## What a run has cost

The last line that `cof run` prints has the sums, and they are in the state:

```bash
jq .runtime.last_run.totals runs/7.json
```

```json
{
  "wall_time_s": 60.523,
  "effects_run": 41,
  "tokens_sent": 2602,
  "tokens_received": 1967,
  "cost_usd": null
}
```

Only `effects_run` isn't the number in that line. It counts the document as well, not just its steps.

The events say which steps the tokens came from:

```bash
jq -r 'select(.ev == "end" and .tokens_sent) |
  "\(.tokens_sent) \(.tokens_received) \(.path)"' \
  live/events.jsonl
```

```
107 13 prime.facts
80 11 prime.drafts.title
96 15 prime.drafts.reply
283 351 prime.duplicates.same
469 102 prime.look.bug.reasons.iter_0.reason
469 225 prime.look.bug.reasons.iter_1.reason
467 700 prime.look.bug.plan
631 550 prime.repair.attempts.iter_0.code
```

The plan and the code make up two thirds of what came back. If the agent has to become cheaper or faster, start there.

`cost_usd` is an amount in dollars, if the service itself reports one. Few do: `perplexity`, and the coding agents `pi` and `claude_code`. For all others, multiply the tokens by the prices of your provider. Those for sent and for received tokens are different, and for a received one you pay several times as much. If a provider reads a part of a prompt from its cache, that part costs less. It is counted in `tokens_sent`, and `tokens_cached_in` in the step's `meta` says how much it was.

The sums include the attempts that failed, since you pay for those as well. One thing is missing from them: the question of an `if` or a `while` with `mode: model` that has no name. Without a name it has no place in the state. Give it one, and it counts.

## A record of all runs

One file for each run is good for looking something up. For "Which runs had a problem this week?" you want all of them in one place. That is what *runtime plugins* are for. They are switched on in the configuration, and then they watch every run. The simplest one writes to a file:

```json
{
  "plugins": ["circuitry.runtime_plugins.jsonl_file"],
  "enabled_plugins": ["circuitry.runtime_plugins.jsonl_file"],
  "runtime": {
    "runtime_plugins": {
      "jsonl-file": {
        "path": "runs/all.jsonl",
        "include_effects": false
      }
    }
  }
}
```

Each run adds a line when it starts, one for each report, and one when it has succeeded or failed. With `include_effects: true`, there is also one for each step. So this shows what went wrong in all the runs so far:

```bash
jq -r 'select(.level == "warning" or .event == "run_failure") |
  "\(.timestamp // .ended_at) \(.message // .error)"' \
  runs/all.jsonl
```

Every line has the document's name, and the label of the run if it has one. A run that fails before its first step, because an input is missing, has its line, too. It has the label then only if you gave it with `--label`, since the name of the document isn't filled in by then.

The others send the same to a place that you may already use for your programs: `sqlite` and `postgres` to a database, `opentelemetry`, `datadog`, `prometheus` and `sentry` to a service that watches over programs, `kafka` to other programs of yours. There are 31 of them. The [catalog](catalog.md#runtime-plugins) lists all, and [their page](../runtime-plugins.md) has the settings. You can also write your own, a Python class with a few methods; the [guide for plugins](../plugins.md) shows how.

A plugin watches a run, and isn't meant to change it. If one fails while it runs, the run goes on. But it gets everything: the whole state, with the text of the issue and the code in it. Before you switch one on that sends something to a service, look at what it sends, and who can read it there.

## When nobody watches

For a run at night, one message is enough, and only if something is wrong. The exit code tells you whether the run failed. So the line in your timer can be this one, where `CHAT_URL` is an address at which your chat takes messages:

```bash
sh issue.sh 7 || curl -d "The agent failed on 7" "$CHAT_URL"
```

That finds the runs that broke. The ones that worked, but didn't repair the bug, are in `runs/all.jsonl`, as warnings. Look there in the morning.

## The agent so far

The agent has a `name`, and four reports: what the issue is, that the repair begins, and how it ended, well or not. The rest is as it was. The whole document is [`examples/16-watching.yml`](examples/16-watching.yml).

## What goes wrong

**The run doesn't start.** The file for `--live-state` must be in a place where you may write, or the run ends before its first step. The one for `--events` is different: if it can't be written, there is a warning, and the run goes on without it.

**The events of yesterday are gone.** `--events` begins a new file with every run. Give each run its own, or use a plugin, which adds to its file.

**The plugin has a wrong name.** In `plugins` stands the name of the Python module, `circuitry.runtime_plugins.jsonl_file`, with a line below. Its settings are under its own name, `jsonl-file`, with a hyphen. If the module can't be found, the run goes on without it. A warning says so, with the name and the file it stands in, and so does `cof doctor`.

**`osi` shows nothing.** It looks for `state.live.json` and `events.jsonl` in the folder that you give it. Under other names it doesn't find them.

**The records are copies.** The live state, the events and what a plugin has written all hold parts of the state. If an issue wasn't meant for everybody, neither are they.

## In short

- `report` lets a document say how far it is. With `level: warning`, it says that somebody should look.
- `name` and `--label` give a run a name, `label` one to a step or a pass.
- `--verbose` shows every step, `--live-state` keeps the state so far, and `--events` what happened and when.
- `osi watch` shows a run while it goes on, with every prompt and answer.
- `runtime.last_run.totals` has the sums of a run, and a runtime plugin keeps a record of all of them.
