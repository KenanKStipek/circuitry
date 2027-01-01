# Resuming a run

Runs stop before they are done. You press Ctrl-C, the laptop runs out of power, a provider is down for an hour. At the end of this chapter you can go on from where a run stopped, and pay only for what is missing. You know which steps are run again, and why some of them have to be. And you can keep every run in a database.

## Go on

This document gives each of the 150 open issues from chapter 14 a label. Call it `labels.yml`:

```yaml
interface:
  inputs:
    open: {type: array, required: true}
  outputs:
    labels: {type: array, path: prime.labels.collected.value}

effects:
  - type: loop
    name: labels
    each:
      in: input.open
      as: issue
    collect: label
    body:
      - type: prompt
        name: label
        template: |
          Which label fits this issue best: parser, output, docs
          or speed? Answer with the one word, nothing else.

          {{issue}}
```

```bash
cof run labels.yml --state open-issues.json --out labels.json
```

After twenty seconds we pressed Ctrl-C:

```
Run interrupted
Error: Interrupted (Ctrl-C/SIGINT)
State written: labels.json
```

91 issues had their label. This goes on with the others:

```bash
cof run labels.yml --resume last
```

It took 14 seconds and sent 59 prompts, one for each issue that was left. The list at the end has all 150 labels, as if nothing had happened.

`--resume last` takes the state of your last run, from the file that its `--out` named. Without `--out` there is nothing to go on from. A command that was refused before its first step, because of a typing error for instance, doesn't count as a run and leaves the file alone. When the run is over, the same file has the new state in it, unless you give it another `--out`. So you can stop and go on as often as you like.

For a run that isn't the last one, name its file with `--state`. `--resume` still needs a word after it, but any will do:

```bash
cof run labels.yml --state labels.json --resume file
```

`--state` alone doesn't do this. It takes the inputs from the file, and all the steps run again.

If you want to see first what is left to do, add `--dry-run --verbose`. You get the names of those steps. Nothing runs, and nothing is saved, so you can go on afterwards as if you hadn't looked.

## What is kept, and what runs

A step is done if it has ended without an error. `--resume` goes through the document from the top, and as long as it finds steps that are done, it keeps their results. The first step that isn't done runs, and so does everything after it. This is the agent from chapter 16, with a few changes that this chapter comes to. We stopped it while the model was writing the plan:

![The steps of the agent, twice. In the first run everything up to reasons is done, and Ctrl-C stops the plan. When the run goes on, the results of the steps that were done are kept. The plan and everything after it run.](../assets/guidebook/resume.svg)

The first run had taken 18 seconds, the second one took 40. It began with the plan.

Why does everything after it run, even if some of it was done? Because the later steps may have read the result of the earlier one, and that is about to be a new one. In a group with `flow: tree` it is different. Its steps don't read each other, so each is looked at for itself, and only those that aren't done run again. If you stop such a group while two of its steps run, those two start from their beginning, and the ones that were done stay done. Only branches that have a step's name in common begin again, even one that was done, because the state has only one of the two. So give each step a name of its own.

**A loop goes on with its first unfinished pass,** as you have seen. For that it needs a name. In a loop with `flow: tree`, the passes end in any order, and several can be stopped at once. The loop notes which ones have finished, keeps those, and goes on in the others.

**A pass belongs to its item.** If you take the file that made trouble out of the list, another one is at its place now, and that pass runs again from its start. In a loop whose passes run in turn, so do all after it, because each can read the one before. With `flow: tree`, only those with another item do.

**An `if` asks its question again.** If it comes to the same branch, that branch goes on from its first unfinished step.

**An `if` or a loop without a name is kept, too.** Its record is in the group around it, under `meta.unnamed`. An `if` that was stopped goes on in its branch. But a loop without a name begins with its first pass, since each pass writes over the one before. It finds what was there before it, and nothing that it had left itself: a sum that it adds up starts from the beginning, too. (A `report` without a name always runs again. That is why you see "It is a bug." once more. It doesn't change anything for the others.)

**The step that was stopped starts from its beginning.** Circuitry can't know how far a program had come. If it was about to open an issue or to send a message, look first whether it did.

## The documents that a document calls

Most of the agent's work is in `agent/bug.yml` and `agent/repair.yml`. Usually the state has only their results, and as long as a `use` isn't done, there are none. So it would start again from its first step. With the setting from chapter 10, the state keeps the steps of the called documents too, and then `--resume` finds its way into them after an error and after Ctrl-C. (If the run was killed, or waited for your answer when the computer was restarted, the state has them anyway.)

```yaml
runtime:
  state:
    record_children: true
```

The state of the agent becomes three times as large by it, about 50 kilobytes. It is worth it. In the figure, `context`, `bench` and `reasons` are in `agent/bug.yml`, and they are kept.

What was done in a called document is only kept if that document gets the same inputs as before and hasn't changed. Otherwise it starts from its beginning. That is about a `use` that wasn't finished. One that was finished is kept like any other step, even if its document has changed since. `cof` then says so in a warning, and you can start there with `--from`.

## What has been cleaned up is gone

This was the first thing that went wrong. We stopped the agent while the tests ran, and went on:

```
Run failed
Error: prime.look: bug: ... prime.bench: bench.tests: ...
```

Look at `bench` again, in `agent/bug.yml`. `checkout` makes a copy of the repository, `tests` runs the tests in it, and `clean_up` in the `finally` removes it. When we pressed Ctrl-C, `checkout` was done and `tests` was not. Then `clean_up` ran, as it should. So when the run went on, it kept the result of `checkout` and started with `tests`, in a folder that wasn't there any more.

A group like this can't be continued. Either it is done, or it has to start over. Say so:

```yaml
- type: dynamic
  name: bench
  resume: restart
  effects:
    - type: tool
      name: checkout
      provider: git
      params:
        args: [worktree, add, --detach, ../agent-bench]
        cwd: {from: input.repo}

    - type: use
      name: tests
      path: tests.yml
      inputs:
        folder: "{{{input.repo}}}/../agent-bench"
  finally:
    - type: tool
      name: clean_up
      provider: git
      params:
        args: [worktree, remove, --force, ../agent-bench]
        cwd: {from: input.repo}
```

With `resume: restart`, a group that isn't done begins with its first step, and nothing in it is kept. If it is done, it is left alone like any other. A `use` can have the same key. The agent has it on `repair`, because `agent/repair.yml` makes its copy in the first step and removes it in the `finally` of the whole document. The attempts that it had made are lost then.

The rule is simple: a group or a document with a `finally` gets a `resume: restart` if its steps need what the `finally` removes. That is true of a copy, a server, a lock.

## When you had to change something

Often a run has failed because something in the document was wrong. Take the first run of chapter 6. `gh` failed, because the repository wasn't on GitHub. Three prompts had been answered by then. We added the line `on_error: skip`, and wanted to go on:

```
Error: triage.yml changed since the run being resumed (content
hash differs) — rerun from scratch, or pass --force to resume
anyway.
```

Circuitry can't tell which of the old results still fit the new document. You can. `on_error` changes nothing in the three answers, so:

```bash
cof run triage.yml --resume last --force
```

The three answers stayed, and the run went on with the group in which `gh` had failed. But if you have changed the template of a step that was done, `--force` keeps its old answer. Then say where to start:

```bash
cof run triage.yml --state runs/7.json --out runs/7b.json \
  --from prime.drafts.reply --force
```

`--from` keeps what comes before that step, and runs the step and everything after it. [The reference](../orchestration-reference.md#run-from-a-step) also says how to give a step an answer of your own, and how to end a run after a step.

An **input** can change, too: `--resume last -e labels='["urgent"]'`. The run then goes on, with a warning that names the old value and the new one. Whatever is done keeps the result that it got from the old value. The exception is a `use`: if it gets something else now, it runs again, with everything after it.

The **model** can change without a word. Resuming with another `--profile` is a good way out if one provider is down. The steps that are done keep their answers, and `meta.model` says who gave them. The profile isn't remembered. Name it again if you want the same one, or take it from the state, as in chapter 15:

```bash
cof run triage.yml --state runs/7.json --resume file \
  --profile-from-state runs/7.json
```

## How a run can end

| What happens | Exit code | The state |
| --- | --- | --- |
| a step fails | 1 | is written |
| Ctrl-C | 130 | is written |
| the terminal is closed | 129 | is written |
| `kill`, or the computer shuts down | 143 | is written |
| the run reaches a limit (chapter 15) | 124 | is written |
| a second Ctrl-C | 130 | is not written |
| `kill -9`, no more power | | is not written |

In the first five cases the `finally` runs, then the state is written, and then `cof` ends. A second Ctrl-C ends it at once, without either. What an earlier run had saved in the same file is still there then, even if `cof` was just writing the new state.

For the last two there is a net: `--live-state` from chapter 16. Its file is written during the run, and it is a state like any other. We killed a run with `kill -9`. There was no file from `--out`, but the live one was there, and the run could go on from it:

```bash
cof run labels.yml --state live/state.live.json --resume file
```

Nobody has cleaned up after such a run, so do that first. In our agent, that is the copy: `git worktree remove --force ../agent-bench`.

## Keeping every run

`issue.sh` writes one file for each issue. If you run it on the same issue twice, the second run replaces the first. A database keeps them all, and needs no `--out`:

```json
{
  "runtime": {
    "persistence": {
      "enabled": true,
      "backend": "sqlite",
      "db_path": "runs/runs.db"
    }
  }
}
```

SQLite is a database in one file, and needs no server. Every run adds a row with its whole state, whether it succeeded, failed or was stopped:

```bash
sqlite3 runs/runs.db \
  "select run_id, created_at, ok, error from circuitry_runs"
```

```
9724bc2e-...|2026-12-27 09:18:53|1|
317de7b3-...|2026-12-27 09:19:06|0|Interrupted (Ctrl-C/SIGINT)
```

The first column is the number of the run. (We have shortened it.) To go on from a run, get its state back into a file:

```bash
sqlite3 runs/runs.db "select state_json from circuitry_runs
  where run_id like '317de7b3-%'" > stopped.json
cof run triage.yml --state stopped.json --resume file \
  --profile laptop
```

`--resume` also takes the whole number itself, without a file. The inputs come from the saved run.

The other backends are `jsonl-file`, which adds a line to a text file, and `postgres` and `mongodb` for a team. [Their page](../postgres-persistence.md) has the settings.

This differs from the plugins of chapter 16. They write down that something happened. This keeps the state, so a later run can use it. It even does so by itself: if a document runs without any inputs, it begins with the state of its last run. Its first step can read there what the last one wrote yesterday. A report that is made each morning can say in this way what is new.

Like every state, these contain everything: the issues, the code, the answers. Delete what you don't need any more.

## The agent so far

The document is [`examples/17-resuming.yml`](examples/17-resuming.yml). It differs in three places:

- `record_children: true`, so that `--resume` can go on inside `agent/bug.yml` after an error or Ctrl-C.
- The `if` that looks for duplicates has a name now, `known`. It shows up by that name in the state. The name is a part of the path, too: the summary reads `prime.known.duplicates.value.same`.
- `resume: restart` is on `repair`, and on `bench` in [`agent/bug.yml`](examples/agent/bug.yml).

`issue.sh` stays as it is. If you have stopped a run of it, this goes on:

```bash
cof run triage.yml --state runs/7.json --resume file \
  --profile laptop
```

The totals of a run that went on are those of the second part. Add the first ones if you want to know what an issue has cost.

## What goes wrong

**Everything runs again.** In a called document, `record_children` may be missing. Or a loop that was stopped has no name. And in a state from 0.3 or earlier, an `if` or a loop without a name counts as not done, and so does a loop with `flow: tree` that wasn't finished.

**An error was skipped, and now the rest runs again.** A step with `on_error: skip` that failed isn't done. It is tried once more, and everything after it in the same chain runs too, even what was fine. In a group that has come to its end this doesn't matter: the group is done, and it is kept as a whole. That is one more reason to put a step that may fail into a group, as `related` in `context`.

This is only so if the run had ended. One that waited for your answer when the computer was restarted is still the same run, and you haven't asked it to try anything again. With `cof answer` it goes on behind the question. A step that had failed stays failed, and nothing before the question runs a second time.

**It fails again, at the same place.** `--resume` doesn't repair anything. If the reason is still there, you get the same message, but at least at once and without paying for the steps before it.

**The wrong run goes on.** `last` is the last run of any document, in any folder. If that was another one, `cof` says so and stops. If it was the same document with another issue, it can't know that you meant a different one. In a script, always use `--state` with the file.

**A run is resumed that was over.** Then all its steps are kept, and nothing happens but one line: `Nothing to do: this run had finished at 14:03.` If that isn't the run you meant, yours was killed before it could save its state. To run a document again with the same inputs, use `cof run --last`.

## In short

- `cof run <document> --resume last` goes on where the last run stopped. It needs the `--out` of that run.
- What is done is kept. The first step that isn't done runs, and everything after it.
- Give a long loop a name, and set `record_children: true` if a document calls others.
- `resume: restart` is for a group whose `finally` removes what its steps need.
- `runtime.persistence` keeps the state of every run in a database.
