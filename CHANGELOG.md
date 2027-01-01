# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) — with the alpha caveat documented in [`docs/stability.md`](docs/stability.md) (`0.x` minor bumps may include breaking changes).

## [Unreleased]

## [0.5.0] — 2027-01-01

A run can ask you now. A step with `provider: ask` shows a question or a whole form, and the run waits for your answer: in its own terminal, with `cof answer` in any other one, in `osi`, or in Circuitry Studio. The answer can come much later: the run outlives a restart of the computer, and goes on exactly where it was. A run can have a limit, for its time, its tokens or its cost. The Studio tries one step again with another text or another model, and keeps what worked. Every tool says which parameters it takes, and a wrong one is found before the run. One tool, `sql`, asks and changes six kinds of databases, from a SQLite file to a ClickHouse server. And an expression means the same in `cof` and in electricity.

**When you upgrade**

- **`== null` and `!= null`** count a path without a value as `null` now. An `if` with `== null` that always took `else` takes `then` when there is no value, and a `while` with it goes on. Nothing warns about this one: look through your documents for `null`.
- **Numbers and texts in expressions:** `string(true)` is `true`, no longer `True`, and `string()` of `null`, a list or a map is an error. So is a whole number divided by a decimal one, which gave `0` for `7 / 10.0` without a word: write `double(state.input.passed) / 10.0`. `cof check` warns where it can see it.
- **Expressions that only `cof` could evaluate**, such as `timestamp('2026-01-02')` or `duration('1d')`, still work, with a warning that says what to write instead. They will be errors in a later release.
- **A wrong parameter of a tool** stops the run before its first step if the tool would refuse it: one that is needed and missing, a value that doesn't exist, or one of the wrong kind. Until now the run began and failed at that step, or the tool did something else. A `gpg` step without `input`, for example, encrypted an empty text. A parameter that the tool doesn't have is a warning, and will be an error in a later release. `cof check` finds them, and [the page of all tools](docs/tools.md) says what each one takes.
- **The tool `postgres`** takes one statement in each `sql`, and none that begins or ends a transaction. A step with several in one text, which worked without `params`, stops the run now: give it `mode: transaction`, with an entry in `statements` for each. With `read_only`, a statement has to begin with a word that asks, such as `SELECT`. The tool's new name is `sql`, with `kind: postgres`; the old one goes on working, with a warning.
- **`anthropic` without `max_tokens`** asks for up to 64,000 tokens, where it was 4,096. A long reply isn't cut any more, and it can cost more. `runtime.adapters.anthropic.max_tokens` sets another limit.
- **A streamed reply** is no longer ended after two minutes, only after a long silence. If you need the old limit, set `timeout_ms` in the prompt or `timeout_seconds` for the adapter.
- **`--out`** is left as it was when a run is refused before its first step, and `state_out` in the summary is `null`. A script that looked for the error in that file finds it in the summary and on stderr.
- **A dry run** is never the last run for `--last` and `--resume last`, and saves its state only in an `--out` that you name with it.
- **`--resume`** keeps more than before: the finished passes of a loop with `flow: tree`, and the finished steps of a branch that was cut off. If the list of a loop has changed, every pass from the first changed item on runs again.
- **A passphrase for `gpg`** with a line break is refused. If yours comes from a file, remove the one at its end.
- **Three outputs of `agents/wizard` and `agents/decompose`** have another path: `prime.turn.decide.kept.value.say`, `prime.kept.value.say` and `prime.kept.value.chunks`.
- **If you have written in Circuitry Studio 0.4.0 or 0.4.1:** a key at the end of a line with a message below it could join the next line to it, and the document was saved like that. Look at the lines after such a place.

### Added

- **A run can ask you something, and waits for your answer** ([#1052](https://github.com/KenanKStipek/circuitry/issues/1052)). A step with `provider: ask` has a question with options, or a form with several fields, and its value is the answer. Other branches go on meanwhile. With `countdown: 20m`, the defaults are the answer after that time, and the clock stands still while you type. Mistakes in a form are errors of `cof check`, each at its line. A document of somebody else needs your yes to ask you something, and steps that a model wrote may only ask with `allow_tools: [ask]`. `--events` has a line when a question begins to wait and one when it has its answer, `meta.question` says who answered and after how long, and `totals.paused_s` how long the run did nothing but wait. That time doesn't count for a limit on the time of the run (`--max-time`). In both engines ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/plugins/ask.md)).
  - **In the run's own terminal**, the question is a form below the run's lines, and you fill it in key by key: options with the arrow keys or their number, long lists by typing a part of a name, an order with `alt+↑↓`, paths with `tab`, and texts of any length in a box that grows with them, or in your own editor with `ctrl+g`. A long text to read before you answer has all the lines that are free. Mistakes are shown at their field, and what other branches print goes on above the form. `esc` puts the question off and keeps what you had filled in. For a screen reader, `CIRCUITRY_FORMS=plain` asks line by line. So do terminals with `TERM=dumb`, small ones, and Windows.
  - **In any other terminal**, `cof answer` shows what waits, in runs of both engines, with the same form. Or it answers at once: `cof answer release publish`, and `--set what=stop` for a form. The first answer counts, and the reply names the run that has taken it. At least four characters of its id name a run, too, and `--step 'prime.both.ok#2'` one of several questions at one path. If you close the terminal of the run, its question stays open.
  - **In `osi`**, a run that waits is `? Waits for You` on every screen, with its question and how long it has waited. Runs has all runs on this computer that wait on top, whoever started them, and the terminal's bell rings once for each new question. `a` opens the form over any screen. The time in which a run only waited is no work: the run's time, what is usual, the ETA and the timeline are without it ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/oscilloscope/README.md#when-a-run-waits-for-you)).
  - **In Circuitry Studio**, the question is a form in place of the step's details: options as cards, a list to search in when there are many, an order that you drag, switches, sliders, days and files. Every question on your computer is on top of the **Runs** screen, also one of a run in a terminal, and the app's icon has the number. **Later** keeps what you have written, also when you quit the Studio. In the Write screen you see the form of an `ask` step while you write it, and can try it ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/studio.md#when-a-run-asks-you)).
  - **With nobody there**, you give the answers when you start the run: over stdin, one line for each question (`echo publish | cof run release.yml`), in a file (`--answers`), or by taking the defaults (`--no-ask`). A run that nobody watches, such as one in `cron`, needs one of these or a `countdown`, or it waits as long as it takes. With `--no-ask`, a run in which a question has neither a default nor an answer doesn't start. In a document that asks, the programs of its other steps get an empty stdin, so that none of them takes an answer away.
  - **A restart of the computer** doesn't end a run that waits, and neither does a crash, a power cut or `kill`. `cof answer`, `osi` and the Studio list it as paused, and your answer starts it again, right after the question. A step that had ended isn't done again, whether it had worked or not, and a `finally:` goes on where it was. If the run can't go on, because its document has changed or an environment variable isn't set any more, they say so before you answer. If what is around the question has to begin again, the run asks again, because the draft or the item can be another one. `cof run --resume <run>` and `electricity run --resume <run>` go on without `cof answer`. `cof answer --no-start` only leaves the answer there, and `--forget` removes such a run, as `x` does in `osi` and the Studio. Ctrl-C ends a run for good, as before. One engine goes on with what the other has left ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/plugins/ask.md#after-a-restart)).
  - `cof check` and the Studio's editor warn of an `ask` in a loop without a name (`asks-again`): after a restart that loop begins again, and asks again whatever was answered. Give the loop a name, and the run goes on in the pass in which it was.
  - Programs that a step starts find the id of the run in `CIRCUITRY_RUN_ID`.
- **`cof wizard`, `cof gen` and Chat write documents that ask you.** If you say that you want to read, choose, approve or correct something while the document runs ("go through each page with me"), the draft has an [`ask`](docs/plugins/ask.md) step there: the run shows it, waits for your answer, and shows the result again after a change. It also asks before it does something that can't be taken back, like sending a newsletter, unless you say that it works by itself. Its default there is the option that does nothing. Until now the wizard was told that a run can't wait for a person, and took all your answers as inputs. The rules that the model gets are about 4400 characters longer for it ([#1052](https://github.com/KenanKStipek/circuitry/issues/1052)).
- **SQL on six kinds of databases, with one tool.** `provider: sql` runs a statement on `kind: postgres` (and CockroachDB), `sqlite`, `duckdb`, `mysql` (and MariaDB), `mssql` or `clickhouse`. `sqlite` needs nothing to be installed and no server, and `duckdb` also asks files: `SELECT * FROM 'orders.csv'`. A value stands in the statement as `%(name)s` for every kind, and goes to the database beside the text, never in it. The rows of a step have the same limit as the output of other tools, 10 MB without `max_output_mb`. Each kind needs only its own driver, and `pip install "circuitry-cof[sql]"` has all of them. The address of a server comes from the environment; `url: {env: SHOP_DB}` names the variable of a second database. [The page of the tool](docs/plugins/sql.md) has all of it. ([#1327](https://github.com/KenanKStipek/circuitry/issues/1327))
- **Fewer steps of the wizard's documents fail with a JSON reply that misses its schema.** The rules now say that a prompt has to show the model the shape of the answer with every key, because most models never see the `schema` ([#1052](https://github.com/KenanKStipek/circuitry/issues/1052)).
- **Circuitry Studio tries one step of a run again, keeps the prompt that worked, and starts a new run from any step.** `r` on a step of a run opens its prompt beside its replies. Change the text or take another model, and only this step runs, with the input that it had, and the question right after it. Up to four tries go side by side with the run's own reply, each with its time, tokens and cost. **Keep This Prompt** puts the text into the document, or into the file that has it, as one edit that you can undo. Nothing else in the file changes. `g` starts a new run from a step: the step runs again, or it gets the reply of a try or a value that you write. What came before is reused and isn't paid again, and the earlier run stays as it is. The new run says where it comes from, and its timeline shows both. Before either starts, the Studio says what a `finally:` has cleaned up since, whether the document has changed, and which files can be written over. Before a try it also says what a tool will do again. Quitting asks about a try that still goes, as it does for a run ([#1107](https://github.com/KenanKStipek/circuitry/issues/1107)).
- **A limit for a whole run.** `runtime.limits: {time: 30m, tokens: 200000, cost_usd: 2}`, in the config and in every document, and `--max-time`, `--max-tokens` and `--max-cost` for one run. The smallest counts, so a document can only lower yours. A run that reaches a limit stops as after Ctrl-C: what is running is ended, `finally:` runs, and the state is saved. It ends with exit code 124, the error says which limit it was and where it was set, and `--resume` with a higher limit goes on from there. ([#1170](https://github.com/KenanKStipek/circuitry/issues/1170))
- **Every tool says which parameters it takes.** [Tools and their parameters](docs/tools.md) is a new page with all 79 tools: what each one needs on your computer, which engine runs it, its parameters with their defaults and the values that are possible, and a short example. `cof info tool:<name>` prints one of them in the terminal, and `cof list --extensions --json` has the same for programs, as has the new file `schema/tool-params.json` in the package. The page, the file and the tables in the other docs are made from one table beside each tool's code, and tests run every tool against it ([#1179](https://github.com/KenanKStipek/circuitry/issues/1179)).
- **Circuitry Studio's editor completes a tool's parameters.** At `provider:` it offers every tool, with what it does, and under `params:` the parameters of that tool: first those that it needs and doesn't have yet, then the others of the `mode` that you wrote, and last those that only count elsewhere, with the reason. Each one says what kind of value it takes, its default and what it does, and where only a few values are possible, they are offered, too. It works for one parameter on each line and for `params: {mode: read, path: notes.txt}` alike, and in a `.json` document with the quotes that JSON needs. A tool that electricity doesn't have says `only in cof` in the list. After a key without a value, such as `params:`, a new line begins two columns further in. A screen reader now reads a name in the list and what is beside it as separate words ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/studio.md#writing-a-document)) ([#1179](https://github.com/KenanKStipek/circuitry/issues/1179)).
- **Circuitry Studio says which model a run will have, and you can choose another one.** The window before a run names the model and where it comes from, and **Change…** opens a list with the models on your computer, those from your settings, what `pi` and Claude Code have, and any name that you type. The Studio remembers the choice for the document. **▶ Run** stays one press; the arrow beside it (**Run With…**, `⇧⌘↵`) opens the window when there is nothing to ask. In the settings, the Studio has a default of its own, for its runs only. Before a document's prompts go to another computer for the first time, the window says where. The Runs screen and the window's first line say which model a run had.
- A reflector's plan that is refused gets another chance. If the plan can't be read, breaks a rule of the language, has too many steps, or uses something that doesn't exist or isn't allowed, the step that wrote it is asked again, with the plan and the reasons. `max_repairs` says how often: 0 to 10, 3 if you don't say. With `max_repairs: 0` the reflector fails at once, as before. `meta.iterations[].repairs` has the refused plans. ([#1021](https://github.com/KenanKStipek/circuitry/issues/1021))
- **The home page has an address of its own: <https://circuitry.studio>.** At the top it offers the download for your computer, with all others behind the arrow. On a phone it shows the video that was made for one. The old address forwards to the new one, and the installer is at `https://circuitry.studio/install.sh`.
- **`electricity run --model`.** It names the model for one run, as `cof run --model` does and with the same order of what counts first: above a profile, the document, `CIRCUITRY_MODEL` and the settings, and below a step that names its own. The older form without `run` has it too, and `--last` keeps it, also when the other engine made the last run.
- **`validate_yaml` returns `warnings`** beside `errors`: what `cof check` warns about in a document, in the same words, on both engines. What depends on the computer, like a missing program or key, isn't in it. `ok` doesn't change for a warning ([#1180](https://github.com/KenanKStipek/circuitry/issues/1180)).
- **`meta.live.limit` says when a call to a model ends by itself.** While a prompt runs, its `meta.live` has the limit that counts for the attempt: how long the model may be silent before its first sign and after it, or how long the whole call may take and which setting says so. Both engines. ([#1183](https://github.com/KenanKStipek/circuitry/issues/1183))
- **`osi` says so when a model has been silent for a while.** After 30 seconds without a sign from the model, a running prompt's row reads `nothing for 2m 10s` and counts on. The step's pane says what that can mean and when the call ends by itself, and for `pi` that a lower thinking level answers sooner. It goes with the next word. ([#1183](https://github.com/KenanKStipek/circuitry/issues/1183))
- **Circuitry Studio says so when a model has been silent for a while.** After 30 seconds without a sign from the model, the running step says `nothing for 2m` in the drawing. Its panel counts on, and says what that can mean and when the call ends by itself, and for `pi` that a lower thinking level answers sooner. It goes with the next word. ([#1183](https://github.com/KenanKStipek/circuitry/issues/1183))
- **`cof check` says when a text takes a whole step.** `{{draft}}` or `{{prime.draft}}` without `.value` puts the whole step into a prompt or a command, as JSON with its times and its cost, and nothing said so. Now it is a warning, in every field that takes a template, in declared prompts, in the files of prompts and in Circuitry Studio: `` `{{draft}}` is the whole step, with its times and cost. Its text is `{{draft.value}}`. `` In a declared prompt only `{{prime.draft}}` is one, as `{{draft}}` can be a key of the section that the prompt goes into. Where a text builds JSON, `{"draft": {{{prime.draft}}}}` has no warning, and `"{{{prime.draft}}}"` in quotes has. In `cof check --json` its code is `whole-step`, and its `fix` adds the `.value`. A misspelled input in the `ref` of an asset is a warning now, too.

### Changed

- A streamed reply is no longer ended after two minutes. It goes on for as long as something comes, and without a setting only silence ends it: ten minutes before the first byte, five minutes after that. With `pi` and `claude_code` it is half an hour, because they print nothing while a model thinks. A reply that isn't streamed gets ten minutes in all. `runtime.adapters.<name>.timeout_seconds` and a prompt's `timeout_ms` limit the whole call, as before, and `timeout_ms` can now be longer than two minutes when the adapter has no `timeout_seconds`. The error says which limit it was and what to set. ([#1164](https://github.com/KenanKStipek/circuitry/issues/1164))
- **A thinking level behind the name of a `pi` model counts before `runtime.adapters.pi.thinking`.** With `--model anthropic/claude-opus-5-6:low` or `model: anthropic/claude-opus-5-6:low`, `pi` got the setting's `--thinking` as well, and took that one. Now the setting is only for a model that names no level itself, on both engines.
- **A wrong parameter of a tool is said before the run.** `cof check`, `cof run`, `validate_yaml`, the check of a plan and Circuitry Studio now compare the `params` of every `tool` step with [what the tool takes](docs/tools.md). A document that works today goes on working. What changes for one that has a mistake ([#1179](https://github.com/KenanKStipek/circuitry/issues/1179)):
  - **It stops the run now, before the first step:** what the tool would refuse when the step runs. That is a parameter that is needed and missing or misspelled, a `mode` or another value that doesn't exist, a value of the wrong kind, and two parameters that exclude each other. Until now the run began and failed at that step, or ended well if it never got there: a step in a branch that isn't taken is checked, too. For a document that a `use` step runs, and for a plan that a model makes, the same is true of their own first step.
  - **It is a warning, and the run goes on as before:** what the tool ignores. That is a parameter that it doesn't have, with "did you mean" for a slip, one that this `mode` doesn't use, and one that another parameter overrides. A run itself says only the first of them ([#1267](https://github.com/KenanKStipek/circuitry/issues/1267)), `cof check` all. **In a later release a parameter that the tool doesn't have will be an error.** Where an `on_error` lets the run go on without the step, a mistake of the first kind is only a warning, too.
  - Nothing is said before the run about a value that is filled in when the step runs, nor about an empty one that the tool takes as if it weren't there. One that the tool would do something else with fails the step then, before the tool begins ([#1262](https://github.com/KenanKStipek/circuitry/issues/1262)). What `params_json` brings is checked just before the tool is called: a mistake of the first kind fails the step, without `retries`, and one of the second is in its `meta.warnings`.
- **`cof wizard`, `cof gen` and Chat write with Circuitry's own tools.** The rules that the model gets name every built-in tool with what it is for, and say to prefer one over a `shell` command that does the same: a draft that reads a PDF, lists commits or writes to a database now uses `pdf_extract`, `git` and `sql`. The model first names the tools that the document will need, at most eight, and then writes with all that they take in front of it, from the tools' own tables; a repair gets the same for the tools of its draft. So it no longer makes up parameters, also for tools that the rules say little about. Every `while` loop gets a `max_iterations`, and the rules know `allow_tools`. Each draft sends 3000 to 6000 tokens more than before ([#1180](https://github.com/KenanKStipek/circuitry/issues/1180)).
- **The wizard repairs what `cof check` warns about, too.** A step that reads a path that no step writes, or a key that is ignored, goes back to the model like an error, three times at most. What is left is in the new output `warnings` of `agents/wizard` and `agents/decompose`, and `cof wizard`, `cof gen` and Chat show it. The draft stays valid, and a repair never makes it worse: you get the valid draft with the fewest warnings, also if the last repair is invalid or the call for it fails, which is told ([#1180](https://github.com/KenanKStipek/circuitry/issues/1180)).
- **Three output paths moved** with that: `say` of `agents/wizard` is at `prime.turn.decide.kept.value.say`, `say` and `chunks` of `agents/decompose` are at `prime.kept.value.say` and `prime.kept.value.chunks`. The old paths have what the last call said, which may be about another draft ([#1180](https://github.com/KenanKStipek/circuitry/issues/1180)).
- **A decomposition plan with a tool that doesn't exist is rejected before it runs.** `meta.decomposition.reason` is `invalid_plan` where it was `execution_failed`, and `meta.decomposition.error` names the tool, as it now has the first errors of the planner's check for every rejected plan. The planner repairs a plan with a warning, too, so one can cost up to three more calls of the model ([#1180](https://github.com/KenanKStipek/circuitry/issues/1180)).
- **A condition with `== null` or `!= null` can take the other way now.** `state.a.b == null` is true, and `!= null` false, when the path is missing or leads to `null`. Until now both were false in an `if` or a `while`, both gave `null` in a `cel` step, and both failed an `expect` whose path was missing. So **an `if` with `== null` that always took `else` takes `then`** when there is no value, **a `while` with it goes on**, and so does the third condition here, which says "missing or null": `!has(state.a.b) || state.a.b == null`. Look through your documents for `null` in expressions. The comparison gives no warning, and no error with `strict: true`. It works in `if`, `while`, `cel`, `expect` and the `when` of a field, in `cof` and in electricity. A comparison with anything but the word `null` stays as it was, and so does `has()` ([reference](docs/orchestration-reference.md#cel-null)).
- **In a `decision` line of `--events`**, a path without a value that the condition only compares with `null` is in `values`, as `null`, and no longer in `unset`.
- **Circuitry Studio says once why a document runs with `cof`.** For a document with tools that `electricity` doesn't have yet, the window before a run had one long sentence for each step, which looked like as many mistakes. Now it says "This one runs with cof", names each tool once, and lists the steps that use them when you unfold it. Another reason, such as `runtime.persistence`, is one short sentence. If `cof` isn't installed or is too old, the window says that first, with the command that installs it. The same words are there before you try a step or go on from one, and Write has a short sentence under the line with the tool ([more about it](https://github.com/KenanKStipek/circuitry/blob/main/docs/studio.md#a-document-that-runs-with-cof)) ([#1217](https://github.com/KenanKStipek/circuitry/issues/1217)).
- `--resume` keeps the finished passes of a loop with `flow: tree`, instead of beginning the whole loop again. A pass that was cut off or that failed goes on inside, and the others run. So a run that asks before each upload asks for each file once and uploads it once, after Ctrl-C, after a kill and after a restart of the computer. A pass belongs to its item: if the list has another item there now, the pass runs again. The loop says which passes have finished in `meta.finished_passes`, also in the live state, and `meta.item_digests` has a digest of each item. The loop needs a name. After Ctrl-C, its `value`, `last` and `collected` have the passes that had finished. `osi` and Circuitry Studio show the kept passes as done. In both engines, and a state that one has left goes on in the other ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/orchestration-reference.md#resuming-a-run-cof-run---resume)).
- `--resume` goes on inside a named branch of a `flow: tree` group that didn't finish, instead of running the whole branch again. A loop whose passes run in turn records each finished pass at once (`meta.completed_passes`, also in `--live-state`), so a run that was killed doesn't do it again either. What a resumed run has still to do again keeps only its `value` in the state, without the `meta` of the earlier run, so it is never shown as finished. In both engines.
- **`string()` in an expression writes a value as CEL does.** `string(true)` is `true` and not `True`, `string(2.0)` is `2`, and a number never gets an exponent: `string(1e21)` is `1000000000000000000000`. `cof` had Python's texts, so a document could take one way with `cof` and another with electricity, which now write the same ([#1232](https://github.com/KenanKStipek/circuitry/issues/1232)). **If a document compares with `'True'` or `'False'`, write `'true'` or `'false'`.** `cof check` warns where it can see it, and a run where it makes such a comparison, once for each expression and with the step.
- **`string()` of `null`, of a list or of a map is an error**, as in electricity, and says what to write instead. It gave `None` and `ListType([IntType(1)])`.
- **A whole number that is too large for CEL is an error of `cof check`.** The condition failed when a run reached it.
- **`type(x)` as the result of a `cel` step is the name of the type**, such as `bool`. It was an error.
- **A whole number divided by a decimal one is an error**, as in electricity: `7 / 10.0` gave `0` in `cof`, without a word, and `3 / 2.0` gave `1`. So is `%`, and both in either order. The error says what to write, which is `double(state.input.passed) / 10.0` for such an input, and `cof check` warns where it can see it: with a number in the expression, `size(...)`, or an input that is declared as `integer` or `number` ([#1237](https://github.com/KenanKStipek/circuitry/issues/1237)).
- **A decimal number divided by zero gives another result now.** `-1.0 / 0.0` is below every other number, where it was above them. `0.0 / 0.0` is no number: every comparison with it is false, also with itself, and only `!=` is true. A text, a list or null divided by `0.0` is an error.
- **`string()` of a time or a duration gives another text now**, the same as in electricity: with the fraction of a second (`1.5s` and not `1s`), and a time always in UTC.
- **`2 == 1.0 + 1.0` is true now**, and so is `type(1.0 + 1.0) == double`. A sum, a difference or a product of decimal numbers was of no type of CEL, nor was a sum of texts or lists.
- **A run says that a parameter of a tool is misspelled.** `algoritm` for the `hash` tool is ignored, and only `cof check` said so. `cof run` and `electricity run` say it now, in the same words, once and before the first step: on stderr, and among the `warnings` of the result. They look into the documents that the document uses as well, and so does `cof check`, which had left these out. ([#1267](https://github.com/KenanKStipek/circuitry/issues/1267))

### Deprecated

- **The tool `postgres` is `sql` with `kind: postgres` now.** The old name goes on working, and so do its settings. `cof check` and a run say what to write instead, and `cof check --json` has the change as a `fix`. ([#1327](https://github.com/KenanKStipek/circuitry/issues/1327))
- **Expressions that only `cof` could evaluate get a warning, and will be errors in a later release**, as they are in electricity: counting with true and false (`int(x)`, `x * 2`), going through a text letter by letter (`text.exists(c, …)`), and a number with spaces or underscores in `int()`, `uint()` and `double()`. They still give the same result. `cof check` says it where the expression shows it, and a run once for each expression, with what to write instead ([#1185](https://github.com/KenanKStipek/circuitry/issues/1185), [#1232](https://github.com/KenanKStipek/circuitry/issues/1232)).
- **More expressions that only `cof` could evaluate get a warning, and will be errors in a later release**, as they are in electricity: `0.5 + 1`, `3.5 - 1`, `0.5 * 3` and `1 + 1u`; `bool()` of a number; `int()`, `uint()`, `double()` and `bool()` of null; `int('0x1f')` and digits of other scripts; `string(1, 2)` and `x.string()`; a duration times or divided by something, or with a minus before it; and `'%5d' % x`. They still give the same result, and the warning says what to write instead ([#1237](https://github.com/KenanKStipek/circuitry/issues/1237)).
- **More expressions that only `cof` can evaluate get a warning, and will be errors in a later release**, as they are in electricity: `timestamp('2026-01-02')` and every other text without a time or a zone, `duration('1d')` and `duration(90)`, `l.filter(i, i.name)` and `l.exists_one(i, i.name)` where that isn't true or false, `getDate(t)` instead of `t.getDate()`, `contains()` of a list, `l.min()`, `list(l)`, `map(m)` and `uint()` of a time. They still give the same result. A run says it once for each expression, and `cof check` where the expression shows it, with what to write instead: `timestamp('2026-01-02T00:00:00Z')`, `duration('24h')`, `l.filter(i, i.name != '')` ([#1268](https://github.com/KenanKStipek/circuitry/issues/1268)).

### Fixed

- electricity: the text of an input of type `integer` or `number` (`-e count=٣`) can have the digits of any script, as in `cof`. CEL's `size(null)` is 0, as in `cof`, instead of an error.
- **A `use` of a library document that doesn't exist is found before the run** ([#1056](https://github.com/KenanKStipek/circuitry/issues/1056)). `cof check` called a document valid whose `ref:` is in none of your libraries, and the run failed when it got to that step. `cof check`, the TUI's Validate view and the MCP server's check report it now, and `cof run` and electricity refuse it before the first step, in the words that the step itself has, also when it is in a document that this one uses. Where an `on_error` lets the run go on without the step, it is a warning. A `ref:` with a template in it and one in the text of an `inline:` child are left to the run, and one that a profile switches off isn't looked up. The check knows the libraries that the document itself sets (`runtime.library.sources`), too. `cof run --skip-preflight` and `cof check --skip-preflight` skip it.
- **anthropic: a long reply isn't cut after 4,096 tokens.** Without a `max_tokens`, the `anthropic` adapter asks for up to 64,000 tokens, on both engines. What a model thinks first counts, so even a short answer could end in the middle. `params.max_tokens` in a prompt and `runtime.adapters.anthropic.max_tokens` in the config win, as before. Set the latter for a model or a server that takes less, such as Claude Opus 4.1 with its 32,000.
- In the profile editor of `cof tui`, each choice and each letter counts at once, in the order in which you make them. A list or a box could tell the editor of an old value when you had already gone on, so it went into the profile that was open by then, or a save missed your last choice. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- The profile editor of `cof tui` doesn't put a draft into another document's profile any more. If you had typed a name that the next document has a profile of, saving wrote over that one. Now that document's own profile opens. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- `cof tui` doesn't end any more when you open a profile whose persistence backend is written as `mongo` or another name that isn't in the editor's list. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- The Run view of `cof tui` keeps a model that you typed under `custom…` when you choose an orchestration or when an adapter's models arrive. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- The Runs view of `cof tui` stays on the row that you chose while a run goes on. With each new state it went back to the first row. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- The Library view of `cof tui` stays on the row that you chose right after a search or `Esc`. It went back to the first row. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- **`cof run` no longer counts the document as one of its effects.** The line `Totals:` said `2 effects` for `learn/hello`, which has one. It now counts the effects that ran, without the documents that they are in: the run's own, and the planning and each plan of a `reflector`. Disabled effects don't count either. The line `Reused:` counts in the same way. In the state, `runtime.last_run.totals.effects_run` is still the number that has them all.
- **`cof`: a stop signal counts for a branch from the moment it arrives.** In a `flow: tree` group or loop, no step, attempt or pass starts after SIGINT, SIGTERM or SIGHUP has reached the process, and no model is asked. On a busy computer, a branch could still start its next step, for as long as the thread that waits for the signal didn't get its turn. On Windows it still can, and on Linux in the instant in which another CPU is taking the signal in.
- **electricity: Ctrl-C ends what a run still waits for.** The first signal now also ends the program that a secret comes from (`runtime.secrets.<name>.command`), with everything it has started, and the wait for an adapter in the checks before a run, as in `cof run`. electricity no longer waits for the lookup of a host name either, which takes long when a name server doesn't answer. An `each` loop with more items than `max_iterations` ends as interrupted if the signal was there first. Once the run is over, Ctrl-C works again, for instance while electricity prints its state into a pipe that nobody reads.
- A step that runs again and fails no longer keeps answers of an earlier run beside its new error, in a run that begins with a saved state. An `if` or a `while` loop whose question gets no answer has no `condition_result`, `answer` or `probability` from before. A loop that ends with an error lists in `meta.failed_passes` only the passes that failed in this run, or that it kept with `--from`. ([#1154](https://github.com/KenanKStipek/circuitry/issues/1154))
- If a condition is of another kind than in the earlier run, such as `cel` instead of `model`, or a loop has a `while:` instead of an `each:` now, the fields of the old kind go from `meta`. ([#1154](https://github.com/KenanKStipek/circuitry/issues/1154))
- A `flow: tree` loop that `--from` goes on in, and that ends before its passes have come together, still lists the passes it kept in `meta.completed_passes` and `meta.failed_passes`. ([#1154](https://github.com/KenanKStipek/circuitry/issues/1154))
- A run that starts from a step (`--from`, `--set`) no longer counts what it does again as reused, in `Reused:`, in `runtime.last_run.reused` and in the `reused` line of `--events`. A failed try of the step that it starts from was counted if a loop without a name was in the same group, and so was what an older run or the pass before had left of the steps after it. The same in electricity.
- Studio: before a run starts from a step in a loop without a name, what the pass before had left after that step is no longer listed as reused, but as running again. So the Studio now warns of a tool there that writes to the same name as the earlier run, and says what a group that starts again took the last time.
- A run that goes on in a later try of a `use` with `retries` no longer counts what the `expect:` checks of the earlier tries have spent in its own totals. The same in electricity.
- A reply that stops because the model's context window is full (`model_context_window_exceeded` from Anthropic, `model_length` from Mistral) gets a warning, with the advice to shorten the prompt or use a model with a larger context. Many other servers say `length` for this and for `max_tokens` alike, so the warning for `length` now names both remedies. ([#1165](https://github.com/KenanKStipek/circuitry/issues/1165))
- **A program that a signal ended is no longer taken for a finished one.** In a parallel group, `cof` recorded such a step as done if it has `allow_nonzero: true`, or is a `gpg` step with `mode: verify`, and `--resume` left it out. It runs again now, as in electricity. And electricity's record of a `while` loop that was stopped after a pass counts that pass in `iterations`, as `cof` does. ([#1170](https://github.com/KenanKStipek/circuitry/issues/1170))
- **`validate_yaml` finds a `use` with a `ref` that no library has.** A document with one was valid for the tool, and an error for `cof check`. For the same reason, a document with a tool that doesn't exist, a `name:` that can't be read, or a `group:` that no `concurrency_groups` defines is no longer called valid. It is checked with the settings it would run with: its own `runtime:` over those of the run ([#1180](https://github.com/KenanKStipek/circuitry/issues/1180)).
- **A question mark inside `{...}` and `[...]` is text.** `cof` refused `params: {question: Publish this?, options: [publish, stop]}` and `{url: http://x/y?z=1}` with "expected ',' or '}', but got '?'". It reads them now, as electricity and YAML itself do. Only a `?` with a space after it is the sign of a key: `{?a: 1}` and `[?a]` had the key `a`, and the `?` is part of the text now.
- **Many tools took a mistake without a word, or refused it too late.** Each of these now takes the value, or refuses the step before it does anything, and says what is wrong. `cof check` says it before the run where the document has the value. electricity does the same for `ffmpeg`, `gpg` and `http` ([#1191](https://github.com/KenanKStipek/circuitry/issues/1191)).
  - **These stop a document that ran before:**
    - `gpg`: a step without `input` fails now. Before, it encrypted or signed an empty text, and `verify` answered `false`. An empty text on purpose is `input: ""`. Only `verify` with `from_path: true` can do without it, for a file that has the signed text inside.
    - `gpg`: with `from_path: true` and no `output`, `encrypt` and `sign` fail when the new file beside `input` is already there. Before, it was replaced. Name it as `output` to replace it.
    - `gpg`: a `signer` that isn't a text fails. Before, it was left out, and your default key signed. YAML reads a key's id such as `12345678` as a number: put it in quotes.
    - `gpg`: an `output` that isn't a text fails. Before, it was left out, and the result, with `decrypt` the readable text, was the step's `value`.
    - `email_smtp`: a `username` without a `password` fails. Before, the email was sent without logging in.
    - `ffmpeg`: `flags` with a filter of their own (`-vf`, `-filter:v`, `-filter_complex`, `-lavfi`) fail beside `filter_complex` or `vf_drawtext`. Before, all of the `flags` were ignored there.
    - `ffmpeg`: a `vf_drawtext` that isn't a mapping fails. Before, the video was written without the text.
    - `vector_search`: `ids` that aren't as many as the `documents` fail. Before, random ones were used.
    - `vector_search`: `ids`, `embeddings` and `metadatas` that aren't a list fail, such as a text from a template. Before, they were left out, and the `ids` were random ones. `{from: <path>}` passes a list as it is.
    - `vector_search`: with `mode: delete`, `ids_to_delete` that aren't a list and a `where` that isn't a mapping fail. Before, they were left out, and all that the other one matched was deleted. With `mode: query` a wrong `where` fails, too. Before, the texts that it should have kept out were found as well.
    - `playwright`: `mode: steps` without any `steps` fails. Before, it opened the page and did nothing.
    - `http`: a `parse` that doesn't exist fails. Before, the answer came as text.
    - `http`: `params` that aren't a mapping, such as `id=5`, fail. Before, the request was sent without them. Empty ones still add nothing.
    - `github`: `labels` that aren't a list fail. Before, `bug` became the labels `b`, `u` and `g`.
    - `linear`: with `mode: list_issues`, a `team` or a `state` that isn't a text fails. Before, it was left out, and the issues of all teams, or with any status, were found.
    - `gdrive`: a `query` that isn't a text fails. Before, all files were listed. A `parent_id` that isn't a text fails, too. Before, the file was put in the top folder.
    - `slack`: a `thread_ts` that isn't a text fails. Before, the message didn't go into the thread. YAML reads `1700000000.123400` as a number: put it in quotes. `blocks` that aren't a list fail, too. Before, the message was sent without them.
    - `system_info`: a section that doesn't exist fails. Before, it was left out.
    - `comfyui`: an `image_output` that doesn't exist, also as `default_image_output` in the config, fails. Before, the picture was saved as a file.
    - `rss`, `html_extract` and `process_list` (`limit`), `rerank` (`top_k`) and `comfyui` (`seed`): a text that is no whole number fails. Before, it was ignored.
  - **These do something else than before:**
    - `ffmpeg`: `flags` beside `filter_complex` or `vf_drawtext` count now, as options of the new file. Before, they were ignored.
    - `ffmpeg`: `flags` that are `null` add nothing to the command. Before, `ffmpeg` got the word `None` if there was no filter.
    - `rss`, `html_extract` and `process_list` take a `limit`, `rerank` a `top_k`, and `comfyui` a `seed`, that comes from a template. Before, only a number that stands in the document counted.
    - `gpg`: with `from_path: true` and no `output`, the `value` of `encrypt` and `sign` is the path of the new file. Before, it was empty.
    - `http`: an empty `parse`, as a template can give it, is `auto`. Before, the answer came as text.
  - **These are refused earlier, before anything is done:** in `vector_search`, a `mode` that doesn't exist, `documents` that aren't a list of texts, `embeddings` and `metadatas` that aren't as many as the `documents`, a wrong `top_k`, and a missing question or a missing choice of what to delete, before there is a folder; in `wikipedia`, a `mode` that doesn't exist; in `github`, a missing `title` or `number` and a `state` that doesn't exist; in `playwright`, `steps` that are wrong; in `comfyui`, a wrong `image_dir`, and wrong numbers beside a `reference_image`.
- **Circuitry deletes only files that it has made, also in a folder of yours.** With `CIRCUITRY_CACHE_DIR` set to an ordinary folder that has one with the name of a library source in it, `cof library refresh` deleted every other folder there. A `service` step with `ports` deleted each `.json` in `runtime.plugins.service.state_dir` that wasn't the record of a running service, in both engines. And `osi` deleted old `.jsonl` files of others in `OSI_HISTORY_DIR` when they came to more than 64 MiB. The folders that Circuitry uses by itself have nothing else in them, so nothing was lost there. ([#1199](https://github.com/KenanKStipek/circuitry/issues/1199))
- **`pdf_extract` keeps the spaces between words.** In a PDF that has no spaces as characters, as LaTeX writes them, the words of small print came out as one: `sameanswertothesamequestion`. The gaps are measured against the size of the letters there now, also in the cells of tables. Other PDFs are read as before. And warnings about fonts from the library behind it no longer fill the terminal. ([#1202](https://github.com/KenanKStipek/circuitry/issues/1202))
- **`osi --log` no longer shows a retry that never happened.** For a step that `cof` had just started, it could print `↻ … retry` although nothing was tried again.
- **Runs in `osi` keeps the cost and the steps of a long run apart.** Between 100 and 149 columns, a run with more than 999 steps had both in one word (`—1433/1457`).
- **Circuitry Studio says before a run that a used document needs `cof`.** If a document was fine itself and used one with a tool that `electricity` doesn't have yet, the window offered **Run**, and the run ended at once with a long error. Now the window says "This one runs with cof" there, too, and what unfolds names the document: "`parts/read.yml`: extracted". The same for a tool that a step only lets a model use (`allow_tools`), and for what the document doesn't have itself: "The config's `runtime.persistence`", or "The run's adapter `litellm`". If you choose another model in the window, it looks again ([more about it](https://github.com/KenanKStipek/circuitry/blob/main/docs/studio.md#a-document-that-runs-with-cof)) ([#1223](https://github.com/KenanKStipek/circuitry/issues/1223)).
- **`osi` no longer draws a run with the steps of a document that has changed since.** The plan was read from the document's path, so after an edit the Flow could show steps that the run knows nothing of, and miss its own. `osi` now compares the document with the hash in the run's state. If it is another text, the Flow, the Tape and the Store have only the steps of the run, and the status line and the run's own pane say `release.yml has changed since this run began`; the same goes for a document that a `use` step ran. A run that `osi` starts keeps a copy of its document in its folder, as Circuitry Studio does, and with that copy all of its steps stay in place ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/oscilloscope/README.md#when-the-document-has-changed)).
- **`--resume` goes on inside a document that a `use` step was running** when its run was killed, right after its last finished step, without `runtime.state.record_children`. Until now that document began again, and uploaded or sent something a second time. This goes for a `use` in a `use`, in a pass, in a branch and in a `flow: tree` group, for a run that ended in the document with `--until`, and for the `--live-state` file of a run that was killed. A run that ended in the second of several `retries` goes on in the second one. The document and its inputs have to be the same, or it begins again. After a failure or Ctrl-C, the setting is still needed. In both engines, and one goes on with what the other has left ([After a restart](https://github.com/KenanKStipek/circuitry/blob/main/docs/plugins/ask.md#after-a-restart)).
- **A `reflector` keeps its plan after a restart.** If its run was killed, waited for an answer, or ended with `--until` in a step of a plan, `--resume` goes on in that plan. Until now it asked the model for another one, and ran that from its start. If the document no longer allows the plan (`--force`), another one is made. In both engines.
- **An `if` without a name goes on after a restart in a `flow: tree` group, too.** Until now such a branch began again as a whole, unless it had finished. If a run that goes on dies while such an `if` asks a model again, the next one still knows which steps of the branch are done. In both engines.
- **Steps with the same name in two branches of a `flow: tree` group:** `--resume` could skip one that had failed or been cut off, if the one in a later branch had finished. Now both branches begin again. In both engines.
- After `--until` had ended a run in an `if` without a name, and the next run was killed there, `--resume` could skip a step that only an older run (`--state`) had done. It runs now. In both engines.
- **electricity: a type isn't a text, and `!!'a'` is an error**, as in `cof`. `type(1) == 'int'` was true, and `!!'a'` gave `'a'`. The same goes for two minus signs ([#1237](https://github.com/KenanKStipek/circuitry/issues/1237)).
- **After Ctrl-C, a group with `flow: tree` keeps what its branches have done.** Until now its node had nothing of them, not even of those that had finished, so `--resume` ran them again: a file that was uploaded before the stop was uploaded a second time. Now a finished branch is there whole, and one that was cut off has its finished steps, as in a group with `flow: chain`. `--resume` goes on from there. This goes for SIGTERM, for a closed terminal and for a limit of the run, too, and for what is in such a branch: a named loop with `flow: tree` keeps its passes there as well. The `finally:` of the group can read what its branches did. In a group that didn't finish, branches that have a step's name in common begin again, because the state has only one of the two steps; give the steps different names, and each branch is kept. That is so after a failure, too, where up to 0.4.1 such a branch was kept if it had finished: now it runs again. If a branch had already failed under `stop_on_error: true`, `cof` now also says that a limit of the run was reached, with exit code 124, where it said only that the branch had failed. `osi` and Circuitry Studio show the finished branches of a stopped run. In both engines, and one goes on with what the other has left ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/orchestration-reference.md#resuming-a-run-cof-run---resume)).
- **`--out` always leaves a whole file.** `cof run` and `electricity run` write the state beside the file and then rename it. A run that was killed just then, or found the disk full, left an empty or cut-off file, and what an earlier run had saved there was gone, too: there was nothing left for `--resume`. Now either the old state or the new one is there. The file keeps its owner and its permissions, a symbolic link stays a link (a hard link doesn't: the other name keeps the old state), and `/dev/stdout`, a named pipe, or a file that can't be replaced without changing who gets at it is still written in place. The same goes for `out_path` in the Python API. ([#1239](https://github.com/KenanKStipek/circuitry/issues/1239))
- When the file for `--out` can't be written, `cof` says which one and why in one line. It printed a Python traceback. ([#1239](https://github.com/KenanKStipek/circuitry/issues/1239))
- `cof run --out /dev/stdout` works in a pipe on macOS: `cof run doc.yml --out /dev/stdout --quiet | jq .prime` was refused, because the file "is not readable". `cof` doesn't ask any more whether a file that it only writes can be read, here and for every other option that names one, such as `--events`. ([#1239](https://github.com/KenanKStipek/circuitry/issues/1239))
- **A tool no longer does something else with a value of the wrong kind.** `cof check`, `cof run` and electricity say it before the first step when the document has the value. When a step or an input gives it, or `params_json`, the step fails before the tool begins, without `retries`. Both engines say it in the same words ([#1262](https://github.com/KenanKStipek/circuitry/issues/1262)).
  - `stdin` and `cwd` of every tool that runs a program take only a text. Before, electricity ran the program with nothing as its input, or in another folder, and said `ok`. `{from: <path>, as: json}` passes a list or a mapping as JSON text. A folder that is called `2026` has to be in quotes. An empty list, `false` and `0` are refused, too.
  - So do `destination` of `tar` and `zip`, `cwd` and `log` of `service`, `persist_path` of `vector_search`, `path` and `region` of `s3`, and `method` of `http` and `webhook`.
  - `header` of `csv` has to be a list. Before, each letter of `a,b` became a column.
  - `flags` and `extra_inputs` of `ffmpeg` take a list as well as a text. Before, a list of `flags` was given to `ffmpeg` as Python writes it, and each letter of a text in `extra_inputs` was taken for a file.
  - `body` of `http` and `content` of `s3` don't take a number, or true or false. Before, `5` was sent as five empty bytes, and `0`, `false` or an empty mapping as nothing. Put it in quotes.
  - `workflow` of `comfyui` and `variables` of `linear` have to be a mapping.
  - Other texts, such as the `subject` of an email, the `body` of a GitHub issue, the `input` of `gpg` or the name of a model, still take a number, but no list and no mapping, not even an empty one. Before, these were sent as Python writes them.
- **A whole number compares with a decimal one**: `1 >= 0.8` was an error, `cannot compare an int to a double`, in both engines, and `0.8 <= 1` wasn't. So a run that went on with a score of `0.95` stopped when the model answered `1`; the bundled `patterns/classify_then_route` did, too. `<`, `<=`, `>` and `>=` now take the two in either order and compare all digits: `9007199254740993 > 9007199254740992.0`. So do numbers with a `u` and without one, `1 in [0.5, 1.0]`, which was an error, too, and `.min()` in `cof` ([#1263](https://github.com/KenanKStipek/circuitry/issues/1263)).
- **`matches()` takes the same texts in both engines.** `'Zoë'.matches('^\\w+$')` was `false` in `cof` and `true` in electricity, so an `if` could take another way. In electricity `\w`, `\d`, `\s` and `\b` and their opposites take only ASCII now, as in `cof` and as CEL has it, also in `[...]`; `\p{L}` is every letter. It reads the rest of a pattern as `cof` does, too: `a{,2}`, `{` and `\Q...\E` work, and `(?x)` or `a{1001}` is an error. The error for a pattern that can't be read says what is wrong with it, in both ([#1264](https://github.com/KenanKStipek/circuitry/issues/1264)).
- **`{{.}}` in the section of a flag is JSON in `cof`, too.** In `{{#input.rows}}{{#done}}{{.}}{{/done}}{{/input.rows}}` a row came out as Python writes it, `{'name': 'Ann', 'done': True}`, and in a tool's `params` its quotes weren't escaped. It is `{"name": "Ann", "done": true}` now, as everywhere else and as in `electricity`. ([#1265](https://github.com/KenanKStipek/circuitry/issues/1265))
- **`pdf_extract` reads letter-spaced lines right.** Labels and headings are often set with wide gaps between the letters. In a PDF that has few or no spaces as characters, such a line came out as `TrackedTitle` or `T r a c k e d T i t l e`. It is `Tracked Title` now, because the gaps of each line are compared with each other. ([#1266](https://github.com/KenanKStipek/circuitry/issues/1266))
- **`timestamp(0)` works in `cof`, too**: the time that is so many seconds after the start of 1970, as in electricity. So do `duration('0')`, and a time with small letters for `T` and `Z`. And the errors for `int('abc')`, `bool('yes')`, `duration('90')` and the like say what can be read; they said `return error for overflow` ([#1268](https://github.com/KenanKStipek/circuitry/issues/1268)).
- **`validate_yaml` has the verdict of `cof check` for a step that saves a file or names a secret.** For every picture of `comfyui` that is saved as a file, with or without an `image_dir`, `save_to` of `http`, `path` of `s3` and `{secret: ...}`, it said "only a document run by path may …", and `cof wizard` tried to repair a draft that was right. In electricity it did so for `http` and for secrets. It judges the text now as a document that you run by its path. A plan that a model makes during a run still may not do these, and is refused as before. So is a text that a `use` runs with `inline:`: its step fails then, before it does anything ([#1269](https://github.com/KenanKStipek/circuitry/issues/1269)).
- **A look with `--dry-run` no longer costs what a run had saved.** `cof run doc.yml --resume last --dry-run` wrote its empty steps back into the file of the run that it went on with, and was the last run from then on. The next `--resume last` took those steps for finished: it ran nothing and said that all was well. Now a dry run is never the last run for `--last` and `--resume last`, saves nothing in `runtime.persistence`, and writes its state only to an `--out` that is named with it. That can't be the file that it began with, and a profile's `out:` doesn't count. ([what a dry run saves](https://github.com/KenanKStipek/circuitry/blob/main/docs/orchestration-reference.md#after-a-dry-run), [#1272](https://github.com/KenanKStipek/circuitry/issues/1272))
- `--resume` and `--from` run a step that was only dry-run, in both engines, also from a state that an older version has left like this. What a real run had done stays done. ([#1272](https://github.com/KenanKStipek/circuitry/issues/1272))
- A loop without a name that begins again when a run goes on (`--resume`, `cof answer`) finds what was there before it began the first time, and nothing that it had left itself. Before, its steps read what the stopped run had left. So a `while` whose condition had been reached made no pass at all, and the step that had failed never ran, though the run was a success. And a sum that goes from pass to pass had the first amounts twice. What's different from 0.4.1:
  - What the stopped run had left of the steps that run again is gone before the first of them runs, also in a chain and in a `finally:`. What was there before that run, from `--state`, stays as it was.
  - The record of such a loop in `meta.unnamed` has `first_n` until it has ended well, and `meta.writes` has some versions with `for_loop`. A run that goes on has `runtime.last_run.first_started_at`, when the first run began.
  - A state from 0.4.1 doesn't have these notes. If the loop had got to its second pass, it goes on as in 0.4.1, and a warning says so. The same warning comes if you have renamed, moved or removed a step of the loop and go on with `--force`.

  In both engines, and a state that one has left goes on in the other ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/orchestration-reference.md#what-begins-again)).
- `--resume` with a changed list doesn't go on in a half-done pass with another item any more, in a named loop whose passes run in turn. Before, `--resume last -e 'files=["a.txt","c.txt"]'` after a failure at `b.txt` never uploaded `c.txt`, and gave it the address of `b.txt`. Now a pass whose item is another one runs again from its start, and so do all after it, also those that had finished, because each can read the one before. What a shorter list no longer has goes. For this, such a loop has `meta.item_digests`, a digest of each item, as one with `flow: tree` does. A state from 0.4.1 has none, and goes on as it did there. In both engines ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/orchestration-reference.md#passes-and-items)).
- **A command that is refused before its first step leaves `--out` as it was.** A wrong option, a forgotten `-e`, an unknown profile, a failed preflight or a document that isn't valid replaced the state of the run before with an empty one, and what that run had done was lost. Now nothing is written then, also where there is no file yet, and `state_out` in the summary is `null`. `--resume last` still means the last run that began, whatever was typed since; `--last` repeats the last command. The same goes for `out_path` in the Python API, where `RunResult.began` says whether there was a first step, and `validate_only=True` writes nothing. In both engines. ([#1275](https://github.com/KenanKStipek/circuitry/issues/1275))
- **An `--out` that can't be written is found before the first step.** If it is a folder, a read-only file, or would be in a folder where nothing may be created, the run ends at once and says why. Until now all the steps ran first, and then their state was nowhere. This goes for a profile's `out:` and for the file that a resumed run writes back to as well. ([#1275](https://github.com/KenanKStipek/circuitry/issues/1275))
- A resumed run that finds nothing left to do says so, and when the run was: `Nothing to do: this run had finished at 14:03.` After a `kill -9`, `--resume last` can mean the run before that one, and nothing showed it. ([#1275](https://github.com/KenanKStipek/circuitry/issues/1275))
- What a run no longer does when it goes on isn't in its state any more, so no later step reads it. That was so for an `if` that takes its other branch this time: a step of the first branch, such as an alarm, was still there, with or without a name on the `if`. A loop that ran again with a shorter list had `last` and passes of the longer one. And a reflector that began again found the plan of the stopped run in its first planning. In both engines ([how it works](https://github.com/KenanKStipek/circuitry/blob/main/docs/orchestration-reference.md#what-begins-again)).
- `--resume` and `--from` say so if the document of a finished `use` has changed since. Its result is kept, like that of every finished step, but until now without a word. The run warns once for each such document, with its name and the path of the step. A `use` that hadn't finished begins again if its document has changed, as before. In both engines. ([#1277](https://github.com/KenanKStipek/circuitry/issues/1277))
- `osi --log` has a line `↻` for every retry of a step, a prompt's too. One whose first try failed at once had none. ([#1278](https://github.com/KenanKStipek/circuitry/issues/1278))
- The message of a failed preflight no longer ends its last sentence with two full stops. ([#1278](https://github.com/KenanKStipek/circuitry/issues/1278))
- **Circuitry Studio: a key at the end of a line with a message below it no longer eats the line break.** In 0.4.0 and 0.4.1, typing at the end of a line that has a problem, a warning or a mark for what only `cof` can run below it joined the next line to it, and more keys could join more lines. The document was saved like that, and could still be valid and mean something else. Undo brings the line breaks back. If you have written in the Studio at the end of such a line, look at the lines after it.
- **Circuitry Studio: a run uses what the editors show.** **Run** and **Run Again** now save every open file that the run reads: the document, the files with its prompts, and the documents that it uses. Until now they saved only the document itself, so an old prompt could run without a word. If another program has changed one of the files, nothing runs until you have chosen between the two texts. If only the run itself knows what it reads, the window before it names the open files that aren't saved. It is the same before you try a step or go on from one.
- **Circuitry Studio shows the steps of the documents that a document uses** ([#1284](https://github.com/KenanKStipek/circuitry/issues/1284)). They have their state in the Flow, while the run goes and after it, and can be selected and tried. Where a new run can't start at one, the Studio says why and where it can. The Studio keeps the texts of the used documents with each run, so a run shows the steps that it had, also when the files are changed, moved or deleted later. `osi`, too, shows the steps of a document that the run has written itself, as soon as its step begins.
- **Circuitry Studio says why a document was refused** ([#1285](https://github.com/KenanKStipek/circuitry/issues/1285)). A run that ended before its first step, for instance for `type: promt`, said only "Failed". The Flow and the line of the run on Runs have the reason now, from cof as well as from electricity, also after the next start of the app. The window before a run says that the document has an error, with a button that goes there in Write. The document can be run all the same, as before.
- **Circuitry Studio: Show the Difference shows the two texts.** If another program had changed a file that you were writing in, the window had almost no room for them: one chose between Reload and Keep Mine without seeing either.
- **Circuitry Studio: in the window before a run, `Ctrl+Enter` (`⌘↵`) runs the document.** Where the menu heard the keys first, nothing happened. Enter in a field of one line goes on to the next field, and no longer puts a line break into the input, which the model got. Shift+Enter begins a new line.
- **A step in a `flow: tree` loop or group no longer fails with `dictionary changed size during iteration`.** While a step read the state (in an expression, an `expect`, a template or the inputs of a `use`), a step in another pass or branch could write to it. Quick steps in many passes met this most. Now each branch reads copies of the containers around it, and so does a runtime plugin that is told of a step in one. electricity was never affected.
- **After `--from` a step in a pass of a `flow: tree` loop, a step that reads its own pass by its number (`prime.<loop>.iter_<N>`) gets the same as in a run in one go:** not what the pass has done so far. Both engines gave it that before.
- **Circuitry Studio on Windows remembers its runs.** No run got into the history there: earlier runs were missing from the list, and a document and its steps never had a usual time. ([#1309](https://github.com/KenanKStipek/circuitry/issues/1309))

### Security

- **`read_only` of the tool `postgres` could be got around.** A `sql` with several statements and no value in it went to the server as it was. With `read_only: true`, `SELECT 1; COMMIT; CREATE TABLE ...` ended the transaction that only reads, and then made the table. It was so since 0.2.0, and it matters if the SQL of such a step comes from a model, or from anybody else you rely on `read_only` against. A `sql` is now one statement, and none can begin or end a transaction. With `read_only` it has to begin with a word that asks, such as `SELECT`, so `COPY ... TO PROGRAM` is refused, too. A function that a `SELECT` calls can still do what the login may, so also use a login that may only read. A step that had several statements in one `sql` on purpose now needs `mode: transaction`, with an entry for each. ([#1327](https://github.com/KenanKStipek/circuitry/issues/1327))
- **A piece of a password could get into an error of the tool `postgres`.** That was so if the password in `DATABASE_URL` had an `@` or a `%` in it that wasn't written as `%40` or `%25`, or if the variable had something else than an address in it, such as a key. The error then showed a part of it: in the terminal, in `cof check` and in the saved state of the run. Now it says what is wrong with the address, without any of it. If you have had such an error, the password may still be in the states of those runs. ([#1327](https://github.com/KenanKStipek/circuitry/issues/1327))
- **Other users of the computer can no longer read the passphrase of a `gpg` step.** It was an argument of `gpg`, so the list of processes showed it while `gpg` ran. `gpg` now reads it from a file that only your user can open, in a temporary folder that is removed when `gpg` has ended, also after a timeout, a cancelled run or a second Ctrl-C. This holds for `cof` and electricity. A passphrase with a line break or a null byte is refused now, since `gpg` would read only the part before it: if yours comes from a file, remove the line break at its end. ([#1063](https://github.com/KenanKStipek/circuitry/issues/1063))

## [0.4.1] — 2026-12-28

A small version that repairs what 0.4.0 still got wrong at the edges. electricity hears a stop signal at once, also on a busy computer. A run that goes on in an earlier one finds the files that were named by that run's time or id. And a step that runs again carries nothing over from the earlier run any more: not the mark that a profile had switched it off, and not its tokens. In `cof tui`, the copy of a profile stays a copy, however fast you are.

**When you upgrade**

- **`{{_timestamp}}` and `{{_run_id}}`** in a run with `--resume`, `--from` or `--set` are those of the run that it goes on in, no longer new ones. A step that runs again writes over the file that it had named by them. A new run has new ones as before, also one that only begins with `--state`. A run's own id is `runtime.last_run.run_id`.
- **The `collected` list of a loop** now has the values of steps that a profile had switched off in the earlier run and that run in this one. It left them out.
- **The exit code of a stopped electricity** is 130, 143 or 129, also if the signal comes during the very last step. It could be 0 or 1.

### Changed

- **A run that goes on in an earlier one keeps its `{{_timestamp}}` and `{{_run_id}}`.** With `--resume`, `--from` and `--set`, a later step now finds the file, folder or branch that a reused step has named by them. A step that runs again writes over the file of that name. A new run has new ones as before, also with `--state` alone. If a step needs the time at which it runs, let it ask: with `date` in its command, or a step before it with the `clock` tool. The run's own id is `runtime.last_run.run_id`, as always. ([#1137](https://github.com/KenanKStipek/circuitry/issues/1137))

### Fixed

- After `--resume`, `--from` or `--set`, the record of a loop or an `if` (`effects_by_iteration`, `effects`) says `"disabled": true` for each kept step that a profile had switched off. It looked as if the step had run. ([#1142](https://github.com/KenanKStipek/circuitry/issues/1142))
- A step that runs, or gets its value from `--set`, isn't called disabled any more because a profile had switched it off in the earlier run whose state this one began with. So the `collected` list of a loop no longer loses the values of such steps, and `cof` shows their results on the terminal and in `cof tui`. In the same way, `meta.edited` goes once the step runs again. ([#1142](https://github.com/KenanKStipek/circuitry/issues/1142))
- A run that begins with an earlier state no longer counts tokens of that run as its own if the file of a prompt is gone, or if a `while` loop ends before it has asked its question. An error in a `finally:`, a list that wasn't there, the parameters of a tool or the mark of a dry run don't stay in `meta` either when the step runs again. ([#1142](https://github.com/KenanKStipek/circuitry/issues/1142))
- **electricity starts nothing more once it has got Ctrl+C or a `kill`.** On a busy computer it could still begin the next step, or the next attempt of a tool that had just failed, a few milliseconds after the signal; if that attempt sent a signal itself, the run ended without its summary. A run that is stopped during its very last step now also ends as interrupted (exit code 130, 143 or 129), never with 0, and not with 1 if that step fails because of it. Ctrl+C in a terminal that is closed right after it no longer skips `finally:` and `--out`. ([#1147](https://github.com/KenanKStipek/circuitry/issues/1147))
- In `cof tui`, what you do right after saving a profile stays: Save As keeps its copy, and a name that you type isn't lost. The editor opened the saved profile once more, over whatever had come since, and the next save could go into the original. The line that says where the profile was saved now stays on the screen, too. ([#1074](https://github.com/KenanKStipek/circuitry/issues/1074))
- In `cof tui`, a copy of a profile keeps its new name when you press Save As while the profile is still being opened. On a slow computer it could get the old name back for a moment, and a save in that moment went into the original. ([#1149](https://github.com/KenanKStipek/circuitry/pull/1149))

## [0.4.0] — 2026-12-27

Circuitry Studio is here, as a preview: a desktop app for macOS, Windows and Linux in which you write a document, see it as a drawing, run it, and look at everything that the run did. [Its page](docs/studio.md) says how to install it. electricity runs on Windows, and documents from a library. The path of a value is the same from everywhere. A run can start from any step of an earlier one and end after any step, and a changed text can be tried in the place of a document without touching its file. And the guidebook is written anew, all twenty chapters of it, with an index.

**When you upgrade**

- **Large outputs:** one tool step brings back at most 10 MB. A step that brings back more fails now, and says so. If yours has to, set `max_output_mb` in the step, or in your config for one tool or for all.
- **`perplexity`** uses Perplexity's Agent API, because the Sonar API is gone. The names of the models still work. Some settings of the Sonar API don't, and neither does a `base_url` that leads to it or to a proxy that speaks OpenAI's form.
- **A `path` in a `use` step** is looked for beside the document first, and then in the folder where you run. It was the other way round. If both have such a file, the run takes the one beside the document, and says so.
- **Documents from a library** can ask for your yes once more: a path or a link that leads out of the library's folder needs `fs-read`, whatever is there. Your own documents run as before.
- **Names in a loop:** if a step in a loop has the name of one before the loop, the name means the one in the loop, also inside a group of that name. Until now such a group still read the outer one.
- **`{{...}}` in a value:** a text that is put into a reflector's plan or an `inline:` document stays as it is. Before, it could be read as a template there.
- **Scripts that call `cof run` or `electricity run`:** `--json --out run.json` prints how the run went when it succeeds, too, not only when it fails; `--quiet` without `--json` still prints nothing. Warnings and the lines of `--verbose` no longer stand before the JSON on stdout: they go to stderr. Beside `--last`, an option that would change the run, such as `-e` or `--model`, is an error now. It was ignored.
- **A profile's `model` and `provider` for a `use` step** count now, for the document that the step calls. They were ignored.
- **`RestTriggerService`** refuses a request with an `out_path`, which it took and ignored. Its answer has the run's outputs.
- **`cof check` finds more.** A tool that doesn't exist, and `runtime.complexity` settings that can't work, fail it now, also in the documents that a document uses. A name in a template that doesn't exist is a warning.
- **A missing program** no longer stops a run before its first step if every step that needs it has `on_error: skip` or `continue`. The run begins, and those steps fail.
- **The Studio's packages aren't signed yet.** macOS and Windows warn before the first start, and [its page](docs/studio.md) shows what they say and how to go on. A Windows PC with Smart App Control on can't run it yet.

### Added

- **`cof check --json` says where a problem is.** The new `problems` has every
  error and warning again as data: a stable code, the path in the document, the
  lines and columns, and, where there is one clear edit that puts it right (a
  misspelled key, an old name, a missing `state.` or `input.`), that edit
  ([Problems as data](docs/orchestration-reference.md#problems-as-data)).
  `inspect` in `electricity-compiler` (preview, Rust) gives the same codes,
  places and edits. (#1024)
- **electricity runs on Windows** 10 and later, on x86-64 and Arm. Each release from this one on has a `.zip` for both, and
  `irm https://raw.githubusercontent.com/kenankstipek/circuitry/main/scripts/install.ps1 | iex` installs it for the current user.
  A cancelled or timed-out step is ended with everything it started, no step opens a console window, and any program of the same
  user can stop a run by its pid. What a library's document may read holds against every way that Windows has to write a path.
  [What is different on Windows](electricity/README.md#on-windows) lists the rest.
- **Circuitry Studio**: the Write screen. Open a folder to see its documents, their prompt files and tests; make a new document, empty or from one of the bundled examples. A document is shown as text, as an outline and as a drawing, and a step that is selected in one is selected in all three. The editor colours YAML, templates and CEL, completes keys, values and the state's paths, finds and replaces, and folds by step. Problems stand under their line in `cof check`'s words while you type, and what `electricity` can't run yet is said there too. Saving never writes over a change that you haven't seen: when another program changed the file you reload it, keep yours, or look at the difference first. (#1027)
- **Circuitry Studio**: the drawing of a document. Steps go across and wrap, a loop, a `dynamic` or a reflector is a frame around its own steps, an `if` shows both of its ways, and the same document always gives the same drawing. (#1027)
- **Circuitry Studio runs documents.** It finds `electricity` and `cof`, starts a run with the environment of your shell, stops it, and leaves it going when the window closes. Its runs are in osi's registry and history, and it lists and follows the runs that osi or a terminal started. A finished run can be taken out of the list, and a document that needs more than a model asks before its first run: which steps need commands, files, the network or the environment, which program or address the document's own settings name, and which documents it uses that can't be read. A document that it uses from a library has a yes of its own, the one that `cof trust`, `cof run` and `electricity` share, so it is given once for all of them, until the library's document changes. For a library that wasn't fetched yet it names the command. The Runs screen has them all, and the Run button asks for a document's inputs. (#1028)
- **Circuitry Studio**: the Flow screen shows a run on its document while it goes: each step's state, the passes of a loop, what a decision said, and the steps that a model wrote. Beside it are the outline with times, tokens or cost, a timeline that can be zoomed, and the story of the run. A step opens with its prompt, reply, what it read and its record; a decision with what it read in each pass and what would have happened otherwise; a plan with the steps that the model wrote. It follows the work until you select something, and again with `f`. (#1028)
- **Circuitry Studio**: the Store screen has every value that a run has written: who wrote it, when, how big it is, who reads it, and how to name it in another step. It searches whole values, and shows one as text, Markdown or a JSON tree. A picture that a value names is shown after a click. (#1028)
- **Circuitry Studio**: the Write screen says what a step did in the document's latest run, and what a value held beside its completion. The Runs screen has the documents opened lately. (#1028)
- **Circuitry Studio can be installed**, as a preview: a `.dmg` for macOS 13 and later (Apple silicon and Intel in one), an installer for the current user on Windows, and `.deb`, `.rpm` and `.AppImage` for Linux, the last two systems on x86-64 and Arm. Each brings its `electricity` along and puts it where a terminal finds it. The Studio updates the one that it put there once no run goes, asks before it replaces anybody else's, and keeps a newer one. On Windows and with the `.deb` and the `.rpm` it goes again with the Studio. macOS and Windows warn of an app that isn't signed yet: [the Studio's page](docs/studio.md) says what they show and how to open it. (#1029)
- **electricity has an archive for a Mac with an Intel processor** in each release, `electricity-<version>-x86_64-apple-darwin.tar.gz`. (#1029)
- **The guidebook has an index and a page of its own, and can be printed.** The PDF is now
  7 x 10 inches, set in Charter with code beside a thin rule, in black with a few quiet
  colors. At its end, about 350 entries lead to the page that explains an option, a field, a
  message or a task; in the EPUB they are links. `python scripts/build-guidebook.py --print`
  writes the same book for a printer: black only, without links, with the page or the
  address in brackets where one would be. It then checks that file for what a printer
  would refuse. (#1044)
- **Circuitry Studio**: your own themes, the same files as osi's. Settings lists the themes of `~/.config/circuitry/themes/` after the built-in ones, and a file with a mistake with osi's sentence and its line. Make Your Own and Make a Copy start a new one: pick a color for any role, and the whole window shows it at once, with the roles that follow it. A color that is hard to read says so, with the nearest one that isn't. A theme that you change in an editor changes in the Studio too. Your own ones can be renamed and deleted; Delete moves the file to the system's trash. (#1067)
- electricity runs `use: {ref: ...}` (preview), for what is on your computer already: the library that comes with Circuitry (it is inside the binary), your own folders in `runtime.library.sources`, and GitHub repositories that `cof library refresh` has fetched. It downloads nothing itself: a repository in your config that was never fetched is refused before the first step, with the command that fetches it (one that only a document of yours names, at the step that uses it, as with `cof`). Library documents need the same consent as with `cof`, and a yes from `cof trust` holds for both. With this, 26 of the 28 bundled orchestrations use only what electricity has. In `osi`, the steps of a library document are in the plan from the start, as those of a `path:` document are. (#1045)
- **`cof check` warns about `state.` in a template.** Only expressions have that name, so
  `{{state.input.issue}}` was always empty. The warning says what to write instead, and
  `cof check --json` has the fix. The same in electricity's check. (#1080)
- **`cof check` says what a misspelled value was meant to be, and `--json` has the fix.** `type:
  promt` can only be `prompt`; the same for `flow`, `prompt_type`, `mode`, `on_error`, the type of an
  input, a key in a condition, and the name of an adapter. One misspelled key is one problem now:
  `templat` no longer also reports that `template` is missing. The same in electricity's check.
  (#1086)
- **A run can start from a step of an earlier one, and end after a step.** `cof run bug.yml --state run.json --from prime.fix.iter_1.review` reuses everything before that step as it was recorded, with the decisions and plans, and runs the step and what comes after it. `--set prime.fix.iter_1.review.value=@reply.txt` gives the step a value of your own, and the run goes on after it. `--until <path>` ends the run after a step and the question that follows it, as a success. The step finds what it found then, also where a later step or a later pass of a loop without a name has written over it: the state keeps that now (`meta.writes`). Where the state can't have it, as in a plan after which a reflector has planned again, the run is refused and the error says where to start. The saved file is never changed. What is reused is told apart from what the new run spends: in the summary, in `--events` (`reused`) and in `runtime.last_run.reused`. `electricity run` has the same options. [The reference](docs/orchestration-reference.md#run-from-a-step) has the details. ([#1106](https://github.com/KenanKStipek/circuitry/issues/1106))
- **`cof check` warns about a template that names an input or a step that isn't there.**
  `{{input.isue}}` when the document declares `issue`, `{{prime.nope.value}}` when no step
  is called `nope`, and a step that runs only after the one that reads it: each was a gap
  that a model fills with something of its own. In a section and in `{from: ...}` too, with
  the names that are close, and a fix if only one is. The same in electricity's check.
  (#1109)
- **`osi <document>` takes `--profile`, `--state` and `--config`**, and passes them
  on to the engine. For electricity, which takes only the path of a profile, it
  looks a name up in the same folders as `cof`. (#1117)
- **A changed text can run in place of a document.** `cof run changed.yml --as issue.yml` reads the text from `changed.yml`, and everything else is as if it stood in `issue.yml`: relative paths, profiles, names, and what `--resume` and `--from` compare. `issue.yml` isn't read or changed, and needn't be there. Together with `--from` and `--until`, that tries a changed prompt on one step of an earlier run. `runtime.last_run.text_path` says where the text came from. `cof check` and `electricity run` have the same option, and electricity as a library takes the text itself. [The reference](docs/orchestration-reference.md#run-as) has the details. ([#1130](https://github.com/KenanKStipek/circuitry/issues/1130))

### Changed

- **The guidebook has a new order, and starts with a first run.** Its first chapter
  goes from installing Circuitry to a document of your own and the record of its run.
  The machine, the machine steering itself, documents and models, and running it follow,
  in twenty chapters. What a document may do on your computer, watching a run, resuming,
  testing and embedding have chapters of their own. New at the front are a dedication,
  acknowledgements and a preface; at the back, every command with its options, a catalog
  of every tool, adapter and runtime plugin, both written from the code, and a glossary.
  Chapters have new numbers, so links to the old files need a change. (#1044)
- **`perplexity` uses Perplexity's Agent API**, since Perplexity no longer supports the
  Sonar API that the adapter used. `model: sonar` and the other Sonar names go on working.
  What is new or different for a document:
  - The sources of an answer are on its record, as `meta.citations`: a list with the
    title, the address and the date of each. A later step can read
    `{{prime.<step>.meta.citations.0.url}}`.
  - The model decides whether a question needs a search. Without one the list is empty.
    `params: {tool_choice: required}` asks for a search every time.
  - `meta.cost_usd` has the cost of the call. `meta.finish_reason` is `completed`, or
    `max_output_tokens` for an answer that was cut off, where it used to be `stop` and
    `length`.
  - These settings of the Sonar API still work under `params`: the search filters
    (`search_recency_filter` and others), `num_search_results`, `reasoning_effort` and
    `web_search_options.user_location`. `stop` is ignored, with a warning.
  - The Sonar API's other settings have no counterpart, and the Agent API probably refuses
    a request that has one: `web_search_options.search_context_size`, `search_mode`,
    `disable_search`, `return_images`, `return_related_questions` and others. The reference
    says what to use instead.
  - The default model is now called `perplexity/sonar`.
  - A `base_url` in your config that leads to the Sonar API, or to a proxy that speaks
    OpenAI's form, no longer works with this adapter: requests go to
    `<base_url>/v1/agent`. Give such an address to an adapter that speaks OpenAI's form
    instead, as an alias of `openrouter` with `api_key_env: PERPLEXITY_API_KEY`. The
    reference shows the lines, under "Perplexity: an answer with its sources". (#1064)
- **Part I of the guidebook, the machine, is written anew.** Prompt, Dynamic, State, Tools
  and Errors now begin with something that runs, explain one thing at a time, and use
  nothing that comes later. The issue agent grows in every chapter: it finds the facts,
  drafts a title and a reply, reads the code and the history, runs the tests in a copy
  that it removes again, and plans the repair. It is in `docs/guidebook/examples/`, with
  the small repository that it works on. New are `yield`, a figure of a chain and a tree,
  a figure of a document beside its state, and when to use which tool. The rule for
  conditions about something that isn't there is now the one that Circuitry follows. (#1044)
- **A run begins without a program that it can do without.** A tool that isn't ready, such as `gh` when it isn't installed, stopped a run before its first step, even if the step had `on_error: skip`. If every step that needs the tool has `on_error: skip` or `continue`, or a group around it does, this is now a warning in `cof check`, `cof run` and `electricity run`. The step fails when it is reached, with the reason in `meta.error`. A tool that doesn't exist or has wrong settings still stops the run. (#1081)
- **Part II of the guidebook is written anew: If, Loop and Reflector.** An `if` that
  decides by a rule, by a model or by a probability; a loop that corrects a text, and one
  that repairs code until the tests pass, with figures of what a pass reads from the one
  before; and a reflector whose plan is checked, refused, written again and run. The
  chapters show what small and larger models really did with them. The issue agent grows
  with each chapter, as files in `docs/guidebook/examples/`. The orchestration reference
  now says where a reflector's results are, and what the planner and its plan can
  read. (#1044)
- **One tool step brings back at most 10 MB, in each stream of a program and
  in each body or file, unless `max_output_mb` says something else**
  (`cof run` and electricity). One search over a folder that held earlier
  results could fill the memory, the state and the next prompt. Over the limit
  the step fails at once: the program is stopped with everything it started,
  `meta.stdout` and `meta.stderr` hold what it had printed, and the error names
  the limit and the setting. **A document that brings back more than that
  stops working until it says so:** set `max_output_mb` (a number of
  megabytes) in the step's `params`, or in the config under
  `runtime.plugins.<tool>` or, for every tool, `runtime.plugins`. A library
  document may lower the limit for itself, not raise it. A prompt with more
  than 1 MB of text is still sent, and `meta.warnings` says how large it is
  and which value in it is the largest. (#1093)
- **The guidebook's third part is new: documents and models.** Chapters 10 to 14 are rewritten for a reader who comes from the first two parts. The issue agent is taken apart into short documents that call each other. It gets a model for each step, from a profile or by the score of the prompt, can run its tests in a container, and looks for issues that report the same bug. The chapter about trust has one table of what a document may do, by how it got to you. The EPUB has its cover, and in the PDF a short table stays on one page. (#1044)
- **The guidebook's fourth part is new: running it.** Chapters 15 to 20 are rewritten. They show how to start runs from a script and use what comes out, how to watch a run with reports, events, `osi` and Circuitry Studio, and how to go on with a run that stopped. A document can be tested without a model, with the answers of an old run, and a prompt by counting how often it is right. Documents run from your own program, in a chat with Claude, and without Python. The last chapter has the finished agent: it takes issues that nobody has read, repairs what it can, and opens a draft pull request. Its documents and scripts are in `docs/guidebook/examples`. (#1044)
- **`--resume` keeps what an `if` or a loop without a name has finished.** Such a step used to leave no record, so it ran again, and with it everything after it. Now the group around it records what it decided and whether it finished (`meta.unnamed`), and a resumed run goes on after it, or inside the branch where an unnamed `if` stopped. An unnamed loop that didn't finish still starts from its first pass. A state from an earlier version is resumed as before. ([#1116](https://github.com/KenanKStipek/circuitry/issues/1116))
- **`cof run --resume <run-id>` takes the inputs from the saved run**, as `--resume last` does. They no longer have to be given again with `-e`. ([#1116](https://github.com/KenanKStipek/circuitry/issues/1116))
- **A relative `path` of a `use` step is looked for beside the document first**, and only
  then in the working directory. It used to be the other way round, so a file of the same
  name where you happened to be could take the place of the document's own. The older
  `orchestration` field has the same order. It matters to you only if both files are there
  and differ: the run now takes the one beside the document, and `cof check` and the run
  warn about it, naming both (`ambiguous-path` in `cof check --json`); about a `path` in the
  text of an `inline:` child, only the run does. When you upgrade, run `cof check` on your
  documents from the folder in which you run them. If you want the file in the working
  directory after all, write a path that leads there from the document, such as
  `../tests.yml`, or an absolute one. A library document that now takes another file asks for
  your consent again. (#1123)

### Fixed

- **`inspect` reads every JSON text that a check reads (preview, Rust).** A tab
  after a colon no longer ends the outline there, and a file that starts with a
  byte-order mark, which a check refuses, has that problem in `inspect` too. (#1024)
- `osi` shows the right document and config for a run that was started with `electricity run`: it took the document for the config. With `-s`, it took the saved state for the document. (#1028)
- `osi` shows a loop's pass that has an `if` without a name in it as done once its steps are; it stayed waiting. (#1028)
- **`runtime.library_refs` has the library documents of nested documents too.** A document that was used by `ref` in a `use` child was missing on the run's record, with `cof` and with electricity, unless the run's own document had used one before. Now every library document that ran is on it, once, however deep it was used. A resumed run keeps the entries of the steps that were done, and says so if a `ref` is at another commit now. (#1057)
- **electricity scores a prompt about twenty times faster.** With
  `runtime.complexity.scoring` on, it compiled a regular expression for each
  keyword in each prompt. A run of 25 prompts lost 0.6 seconds to that. The
  scores are the same.
- **Every entry in a prompt's `meta.attempts` has its token counts.** The last entry of a prompt that failed for good had `null` for `tokens_sent` and `tokens_received`, with `cof` and with electricity, though its own `fallback_attempts` had the numbers. It now has the counts of its last call, like the entries before it. (#1082)
- **A second Ctrl-C right after the first leaves nothing running.** When the two came a few milliseconds apart, a program that the run was just starting, for a step or for a `finally:`, could go on after the run had ended, with `cof` and with electricity. Now a second Ctrl-C or SIGTERM ends every program that the run has started, however close it is to the first. A `service` that is on record still goes on, for a later `stop`. With electricity, a single Ctrl-C also left a `service` running that had no record yet, and sometimes what a stopped program was starting itself at that moment. (#1083)
- **electricity's check looks at the documents that a document uses, as `cof check` does.** One that
  isn't there or has a mistake of its own is a problem now, and so are documents that use each other
  by a path from the folder that a run starts in, which `inspect` takes as `working_dir`. A
  `{file: ...}` in a document from the library cache has to stay in the folder that the document came
  in, as in a run. Circuitry Studio shows all this at the step. `cof check --json` names the step,
  too. (#1087)
- `cof trust` marks what a project's config says under `runtime.secrets`: a `command` there starts a program, and `keychain` and `env` read a secret of this computer. It no longer marks a setting of an adapter or a tool that is only a limit, such as `timeout_seconds` or `max_output_mb`, and it says of an adapter's `binary`, `env` and `extra_args` that they decide what is executed. (#1091)
- **The path of a value is the same from everywhere.** `{{prime.g.a.value}}` read
  nothing, without an error, in a group in the body of a loop, in a group in an
  `if` without a name after another step, and below a branch of a tree; and
  `{{prime.g.l.prev.s.value}}` read nothing in a loop in a group. The full path now
  works in all of them, in templates, `{from: ...}` and CEL, on both engines. The
  short forms still work, the branches of a tree still don't see each other, and a
  finished state looks as before. If a step in a loop has the name of one before
  the loop, the name means the one in the loop, now also while a group of that
  name is still running. (#1095)
- **`cof check` names the paths that read nothing**: a step without the group, `if`
  or loop that it is in (it says the whole path), a step of a loop without the pass,
  also after the loop and with the full path, `prev` outside its loop, and a step
  in another branch of a tree. In a loop without a name it says that such a path
  reads the pass before. (#1095)
- **The steps of a plan can read each other in templates.** In a `reflector`'s plan
  and in an `inline:` document, a tag that names one of its own steps, such as
  `{{prime.facts.value}}` or `{{> facts}}`, is filled in when the step runs. It was
  filled in from the document around it before the plan started, and was empty. If
  both have a step of that name, the plan's own counts, and a warning says so. The
  text that a planner gets now explains it. On both engines. (#1096)
- A `{{...}}` in a reflector's goal reaches the planner as it is written. It was
  left out. (#1096)
- **A plan with a tool that doesn't exist is refused before its first step**, with
  the names of the tools that there are, also when the step has an `on_error`. It
  used to run up to that step. The same holds for an `inline:` document. (#1096)
- A value that is put into a plan or an `inline:` document is never read as a
  template there, unless it is the document itself or a part of its steps. A
  `{{...}}` in an input or in a model's reply could read that document's own steps,
  also with a brace written as `\x7b`. A long value full of `{{` doesn't hold the
  run up. (#1096)
- **A tag at a security-sensitive key** (`provider`, `shell`, `path` and the like)
  **that waits for a step of the same `inline:` document** makes that document a
  generated one, with the limits of those. (#1096)
- **Three answers that were wrong in small ways, on both engines.** A `boolean` prompt
  reads `**Yes.** because ...`, with the period inside the bold, as a yes.
  `{{prime.x.value.0}}` is empty text when the value is null, like every other gap, and no
  longer fails the run. A tool's `cwd` that doesn't exist is reported as that, not as a
  missing program. (#1097)
- **`cof check` looks at `runtime.complexity`.** Bands without a last one for every score, `routing`
  without `scoring` or a misspelled weight passed the check, and `cof run` then refused to start.
  Now the check says the same as the run, for the settings of the config and of the document, and
  names the file. electricity's check says it about a document, too. (#1101)
- **`meta.model_reason` is `explicit` for a step whose `provider` names the model.** With `provider: "openai:gpt-6-luna"`, the model ran, but the record said `default`, or `router` with routing on, and `--explain-routing` with it. `meta.adapter` and `meta.model` now name that adapter and model from the start of the step, and also when it fails. When a later attempt answers instead, the reason is that of the rest of the chain, as before. The same with `cof` and with electricity. (#1102)
- **The command that fetches a library can be copied, whatever the library is called.** `cof library refresh <name>` in a message now has the name quoted for a shell where it needs that, with `cof` and with electricity. A document can name libraries of its own, so a name with `;` or `$(...)` in it could run something else. A line break or another control character in the name no longer changes what the message looks like. (#1103)
- **`cof check` finds a tool that doesn't exist, also with `--skip-preflight` and in used documents.**
  `provider: nosuch` is a mistake in the document, not something that this machine lacks: `cof
  check` names the step and, for `rigrep`, says `ripgrep` and has the fix. It looks at the documents
  that a document uses, too, those of a library included, and says which one it is in. The same in
  electricity's check. (#1110)
- **A chat with `circuitry-mcp` no longer fails on the config's model.** The
  assistant is the model there, so a `default_model` in the config, an adapter's
  default and the config's routing table are left out. A model that the document
  or a step names still ends the run with the message that says what to do
  (`override_model`). A step with its own `provider:` keeps the config's model.
  (#1111)
- **`RestTriggerService` answers with the run's result, and refuses `out_path`.** The
  answer has the run's id (`run_id`) and `outputs`, the values of the document's
  `interface.outputs`; the rest of the state stays out of it. A request with an
  `out_path`, which was taken and ignored, is a 400 that says what to do: the
  service's owner can keep every run with `runtime.persistence`
  ([REST trigger](docs/api-reference.md#rest-trigger)). A document name that is too
  long, a `state.runtime` that isn't an object, and a body that can't be read are a
  400 as well, where they raised an exception. (#1112)
- **`cof run --json --out run.json` says how the run went when it succeeds, too.**
  It printed nothing then, and a JSON object only for a failure. Now both have
  `ok`, `error`, `warnings` and `state_out`; the state is in the file. The same
  without `--json` when the output isn't a terminal, for `cof run-library`, and for
  electricity. `--quiet` without `--json` still prints nothing for a success. (#1113)
- **`cof run --tail` into a pipe prints the value and nothing else.** The header
  came before it unless `--quiet` was there. With `--tail`, what `--verbose` and
  `--explain-routing` say goes to stderr, for `cof run-library` as well. (#1113)
- **`--last` no longer ignores the options beside it.** The ones that say how the
  run is shown and saved count, `--out` for instance, and the next `--last` and
  `--resume last` know them. Any other, such as `--model` or `-e`, is an error that
  names it, and so is a document. `electricity run --last` does the same.
  `--last --dry-run` is a look at the last run: it writes only to a file that you
  name beside it, nothing goes into `runtime.persistence`, and the next `--last` is the real run again. (#1113)
- **A wrong name in `plugins` is one sentence.** It says which plugin isn't there
  and which file names it, instead of a Python traceback, in the run's warnings
  and in `cof doctor`. The run goes on without that plugin, as before. (#1114)
- **Runtime plugins hear of a run that fails before its first step**, for a
  missing input or profile, for example. They get `on_run_start`, where a plugin
  reads its settings, and then `on_run_failure` with the error. (#1114)
- **Runtime plugins get the run's label**, as `context.label`, and `jsonl-file`
  writes it in every line. (#1114)
- **A profile's `model` and `provider` for a `use` step count.** They were ignored
  without a word. Now every prompt in the called document runs with them, except
  one that names its own, and `meta.model_reason` says `profile`. In both engines.
  (#1115)
- **`osi --label` works with electricity.** The run failed with "No such option"
  before, because osi started electricity in a form that has no `--label`. (#1117)
- **The complexity score no longer counts `{{=<% %>=}}` as a reference.** That tag only
  changes the delimiters. It raised a prompt's score as a value would, and the reason for a
  prompt that couldn't be split could name it. The same in electricity. (#1121)
- **A `use` that runs again shows only the steps of that run.** In a loop without a name, every pass runs the `use` in the same node. If its document failed in a later pass, or took another branch of an `if`, the state still had the steps of the pass before under it, next to the new error. With `cof` and with electricity. ([#1126](https://github.com/KenanKStipek/circuitry/pull/1126))
- **`--live-state` leaves half a second between two writes on a slow disk, too.** The pause was counted
  from the moment when a write began, so with a slow disk or a large state the next one followed right
  after, and electricity's run waited for each. With `cof` and with electricity. (#1128)
- **The first step of a pass reads by its short name what the pass before left, wherever a loop without a name stands.** In a repair loop, `{{review.value}}` in the first step is the review of the last pass. When the loop was in an `if` with a name, or in a pass of a loop with a name, the first step got nothing, without a warning. With `cof` and with electricity. ([#1132](https://github.com/KenanKStipek/circuitry/issues/1132))
- **`--verbose` leaves the JSON alone.** With `--json`, or into a pipe, the lines of `cof run --verbose` and `cof run-library --verbose` came before the JSON on stdout, so `jq` could not read it. They go to stderr now, as they do with `--tail`. On a terminal, they look as before. The `Warning:` lines that `cof run` prints before a run starts, such as the one for `--last --from` without `--out`, go to stderr like its other warnings. (#1133)
- **osi names the right document for a run that it finds by its command line.** In `cof run --model qwen4 doc.yml --events run.jsonl`, it took `qwen4` for the document. It knows every option of `cof run` that takes a value now: `--from`, `--set`, `--until`, `--model`, `--profile-from-state` and `--decompose-out` were missing. (#1134)
- A file in a `folder` library that isn't a document no longer takes the library away. On cof,
  every lookup in it failed, and so could `cof list`, where the file wasn't UTF-8 text, had a
  date like `2024-02-30` or had `effects: 5`, for example. `cof list` says of one that isn't
  readable YAML that it can't be read as a document. cof doesn't stop any more at a
  `config.json` or a profile that is a link into a folder you can't open. On cof and
  electricity, a library's `manifest.json` that isn't a regular file gives no names, and a
  resumed run leaves out such a prompt file: both waited for ever if it was a pipe. (#1136)
- With Python 3.10, a link that leads into a folder you can't open no longer hides other entries of a `folder` library. `cof` missed those in the folders that the system lists after the link. ([#1139](https://github.com/KenanKStipek/circuitry/issues/1139))

### Security

- **A library document is asked about its paths and links to files outside its own folder,
  whatever is there.** A path that goes through a folder or link that is neither in the
  library's folder nor above it is outside, wherever it comes back
  (`../notes/../lib/part.yml`, or `../notes/part.yml` where `notes` is a link to `lib`): it
  needs `fs-read`, whether `notes` is there or not, also where the document names the same
  file by a path of its own. An absolute link that the library itself holds stays its own. A
  document needs `fs-read` too if it names an entry of a `folder` library that is a link out of your
  libraries, wherever the link leads, or looks for a name in a library whose `manifest.json`
  is such a link. A document that has one of these can ask once more after you upgrade. A
  plain name in the older `orchestration` field (`summary`, not `summary.yml`) is a file of
  the document's own or a library entry, never a file of yours. Your own documents run as
  before. On cof and electricity. On Windows, cof asks about a path only where it ends
  outside; electricity asks also where it goes through another folder and comes back by
  `..`, but not where a link outside leads back. (#1136)

## [0.3.0] — 2026-12-26

What the outside world had broken works again, and a first run shows what the model said. The `mcp` and `notion` tools work with their services' current versions, every provider has a default model that exists, and `web_search` really searches the web. electricity runs twice as many tools, osi takes color themes of your own, and there is [a home page](https://kenankstipek.github.io/circuitry/).

**When you upgrade**

- **`gpg`:** a step that was given a `passphrase` wrote it into the run's state, in all versions before this one. If you used that, delete the state files of those runs (`--out`, `--live-state`, saved runs), or change the passphrase.
- **`mcp`:** a tool that reports an error fails its step now. With 0.2 it passed for a success, so a document can stop where it used to go on by mistake. A list or a number that a tool returns is the step's value as it is, no longer text.
- **`web_search`:** a search that names no `engine` uses the first service whose key is in your environment, and its value is then a list of results. `engine: duckduckgo` keeps the old value.
- **Models:** when neither you nor the document chose a model, each provider has its own default instead of `llama3.1:8b` everywhere. Most of these defaults are new, because the old models were switched off. A run says which model it used, as before.
- **llama.cpp:** the `llamacpp` adapter looks for its server on port 9931, where llama.cpp has moved, and then on 8080. `base_url` in your config names another one.
- **`cof run` on a terminal** shows the result before the totals. Output that goes to a file or another program is the same as before.

### Added

- **`web_search` searches the web: with Brave, Tavily, Exa or your own SearXNG
  server.** Set `BRAVE_API_KEY`, `TAVILY_API_KEY` or `EXA_API_KEY`, or
  `SEARXNG_URL`, or name one with `engine`. All four give a list of
  `{title, url, text, date}`, and take `max_results`, `recency`,
  `include_domains` and `exclude_domains` where the service can do that; the
  service's own reply is in `meta.raw`. A key only goes to its own service: a
  document can't say where that is, only your config can. `cof doctor` and
  `cof check` show which engine is used and what it lacks. See
  [`docs/plugins/web_search.md`](docs/plugins/web_search.md). (#1016)
- **Your own color themes in osi.** A TOML file in
  `~/.config/circuitry/themes/` is a theme: `base` names the theme it starts
  from, and `[colors]` changes any of its roles, `#rrggbb`. Roles that follow
  another one, such as the key hints, change with it. `--theme` and
  `OSI_THEME` take it by its file's name, and `T` goes through your own themes
  after the built-in ones. `osi themes` (`--json`) lists every theme, light or
  dark, and where it is from. A file with a mistake is reported with its line,
  and osi starts without it.
- **A program that shows a document can ask what is where in it (preview, Rust).**
  `inspect` in `electricity-compiler` takes the text of an orchestration, saved or
  not, and returns its steps as a tree, the inputs it declares and reads, what a
  check says about it, and everything in it that electricity can't run, each with
  its lines, columns and bytes in the text. It knows which step every template and
  expression reads, works on a text with mistakes as far as it can be read, and
  runs nothing. [`electricity/docs/inspect.md`](electricity/docs/inspect.md)
  describes it. Most problems have the code `other` for now. (#1024)
- **Circuitry Studio**: the first piece of a desktop app for macOS, Windows and Linux, in `studio/`. Its window has the five screens' tabs, panes that can be resized, a command palette, a help sheet, native menus and osi's ten named color themes, with a preview and a theme each for the system's light and dark. The screens are still empty, and there are no installers yet: `studio/app/README.md` says how to build it. (#1026)
- **A home page:** <https://kenankstipek.github.io/circuitry/>, with the video, one document beside the run it made, and the guidebook as PDF and EPUB. The installer is there too, so the install command is shorter: `curl -fsSL https://kenankstipek.github.io/circuitry/install.sh | sh`. The logo files are in `docs/assets/brand`. (#1033)
- **electricity runs Circuitry's command tools:** `git`, `ripgrep`, `pytest`, `sed`, `pandoc`, `docker`, `kubectl`, `linter`, `ocr`, `mediainfo`, `exiftool`, `yt_dlp`, `ping`, `traceroute` and `7z`, and also `gpg`, `diff_patch` and `pdf_render`. It builds 36 of the 77 tools now, and the bundled `agents/agent_loop.yml` runs on it. `osi` shows the command line of a command tool, as it does for `shell`. (#1045)

### Changed

- **A `web_search` that names no `engine` asks the search service that you have set
  up.** With one of those variables in your environment, its value is the list of
  results instead of DuckDuckGo's answer; `engine: duckduckgo` keeps that. One with
  a `base_url` or `query_param` works as before. DuckDuckGo can't do `max_results`,
  `recency` or a limit to domains, which is an error now, where they were ignored.
  (#1016)
- **`cof run` on a terminal shows the result.** A run that ended well used to
  end with `Run succeeded` and its totals, and what the model said was only in
  the state. Between the two, `cof run`, `cof run --last` and `cof run-library`
  now show the declared `interface.outputs`, each with its name, or, for a
  document without any, the value of the last effect that ran, with its path in
  the state. (An effect that cleans up under `finally:` counts only when no
  other has a value.) Text is shown as it is, a list or an object as YAML, and
  after 40 lines how many more there are. `--print`, `--json`, `--quiet`,
  `--tail` and output that isn't a terminal give what they gave before.

### Fixed

- **A failed call of the `mcp` tool fails its step again.** With version 2 of the
  MCP SDK, which cof requires, a tool's error counted as a success and
  `fail_on_error` did nothing. Structured output is read again too: a list or a
  number that a tool returns is now the step's `value` as it is, not as text.
  `operation: list_tools` returns every page of a server's tools, each with its
  `input_schema`. (#1014)
- **The `notion` tool works with `notion-client` 3.** `query_database` stopped with
  an `AttributeError`, with 2.6 and 2.7 as well: a database now holds data sources,
  and those are queried. With a `database_id` (or a `parent_id` for `create_page`)
  the database's data source is looked up; if it has several, the error lists their
  names and ids. The new `data_source_id` names one, and saves the look-up: an
  integration that may add pages but not read the database needs it for
  `create_page`. Older versions of `notion-client` 2 still work. (#1015)
- **`web_search` says so when DuckDuckGo has no answer,** which is so for most
  questions, and names what to set up for a web search. The effect still succeeds;
  the warning is in the log, in `meta.warnings` and on its `end` line in
  `--events`. (#1016)
- **A run in which nobody chose a model uses the default of the adapter it calls.** With `default_adapter: groq` and no model anywhere, `cof run` sent Groq `llama3.1:8b`, which is a default for Ollama. Now each call gets `runtime.adapters.<name>.default_model` from the config, else the adapter's built-in default, also for a `provider:` on one effect and for each of `provider_fallbacks`; `claude_code`, `pi`, `cyberdiner` (its `default_tier`) and `host_claude` get no model and pick one themselves. Ollama and the local servers still get `llama3.1:8b`, and nothing changes where a document, `--model`, a profile, `CIRCUITRY_MODEL` or the config's `default_model` names one. Both engines.
- **Built-in default models that their providers have shut down, or have a newer version of, are replaced**: `openai` is `gpt-6-luna` now (`litellm` too), `anthropic` `claude-sonnet-5-6`, `openrouter` `~openai/gpt-luna-latest`, `gemini` `gemini-3.5-flash-lite`, `groq` `openai/gpt-oss-120b`, `together` `zai-org/GLM-5.3-Flash`, `cohere` `command-a-03-2025`, `deepseek` `deepseek-flash`, `xai` `grok-4.3`, `fireworks` `accounts/fireworks/models/glm-5p3-flash`, `nvidia-nim` `qwen/qwen4-35b-a3b`, `databricks` `databricks-gpt-oss-120b` and `qwen-dashscope` `qwen3.7-plus`. When a provider doesn't have the built-in default, the error says that nobody chose it and how to set one. These defaults change when providers retire models: name the model in a document or config that must not change.
- `cof setup`, `cof doctor` and the TUI list the current Claude and OpenAI models, and `cof setup` suggests a provider's built-in default, not the first and most expensive of its models.
- **The `llamacpp` adapter finds a current `llama-server`.** It looks on port 9931, the server's default since October 2026, and on 8080 when the connection to 9931 is refused; a `base_url` in the config is used as it is. `cof setup` and `cof doctor` look for the server in the same places and list it. Both engines.
- **`deterministic: true` no longer fails on models that refuse a temperature**: Claude 4.7 and later, and OpenAI's `gpt-5` and later while they reason, also behind OpenRouter. The temperature 0 that it adds is left out for them, and a warning on the effect says so. A `temperature` that the document sets is still sent. Both engines; [which models](https://github.com/kenankstipek/circuitry/blob/main/docs/orchestration-reference.md#models-that-cant-be-made-deterministic).
- **A reflector's plan that uses a missing document is refused before it runs.** With
  a `use` of a `ref:` or `path:` that can't be found, the steps before it ran first,
  and couldn't be taken back. Now the reflector fails before the plan's first step,
  and its error names the document. A plan that writes a document in one step and
  uses it by its path in a later one is refused too, unless that `use` has
  `on_error: skip` or `continue`. On cof and electricity. (#1020)
- **The guidebook says what the program does.** A condition's `mode` is required, a CEL
  expression without `state.` is refused by `cof check`, and only an unset read that
  decides a CEL expression's result makes it false. The shapes at the start of the
  chapters have the fields they lacked, and smaller mistakes are corrected: the four
  complexity switches, the effects `cof score` can't score, the event kinds, which
  effects have no `on_error`, the `on_report` hook, what a library document may set
  for `comfyui`, and how a document's `runtime:` block meets config's. The
  orchestration reference and other pages are corrected where they said the same.
- **The grammar has every effect and every field.** `yield`, `report` and the missing
  fields are in it, and a test compares it with the schema.
- **The PDF and EPUB guidebook show comments in examples as they are written.** The
  build added a `#` to each comment line at the left margin.
- **The guidebook's Gordon Pask quotations show that they are parts of longer
  sentences**, with page numbers.
- **A second Ctrl-C ends a run at once, with nothing recorded after it.** It kills
  the `finally:` step that is still running, and then the run. On a busy machine
  electricity could still write that step's end to `--events` in between, and what
  came after it; `cof` could where steps run side by side. (#1066)

### Security

- **A `gpg` step no longer saves its passphrase.** With a `passphrase`, a step that
  succeeded wrote it into the state, in `meta.raw.args`, and in `meta.stderr` where
  `gpg` had printed it. Both show `***` now, as an error already did. State files of
  earlier runs still have it: delete them, or change the passphrase. (#1045)

## [0.2.2] — 2026-12-25

Fixes found right after 0.2.1. electricity no longer crashes when an environment variable isn't valid text. On macOS, a document in the library cache asks for your consent behind a link that nobody may read, too. Upgrade if you use electricity, or if your library cache is behind such a link.

**When you upgrade**

- A library document that names a file that isn't there with `use: path:` needs `fs-read` now. If you approved one like that before, it asks once more.

### Fixed

- **electricity runs whatever is in the environment (preview).** With any variable
  that isn't valid UTF-8 text, it stopped with exit code 101 at the first `prompt`
  or `http` step and wrote no state. Where that variable is the proxy, the step
  fails and says so, on cof too, which showed a codec's error. (#1006)
- **A library document that names a file by `use: path:` asks for `fs-read` whether
  that file is there or not.** It asked only when it was, so one that ran without
  asking knew that you don't have the file. On cof and electricity. (#1008)
- electricity finds a path behind a link where cof and the system do. A
  `result_file` with a `..` in it, in a `cwd` that is a link, was looked for in
  another folder than the `agent` wrote it to, and `save_to` refused a link that
  leaves the working directory and comes back to it (preview). (#1009)
- cof on macOS runs a document behind a link that nobody may read, as the system
  opens it. With Python before 3.13 it stopped with `Permission denied`. With 3.13,
  and on electricity, one in the library cache counted as yours behind such a link:
  now it asks for your consent as it does by its own path. (#1010)
- `cof score`, `cof info` and the profile editor in `cof tui` take the `--profile` that
  a run takes. For a library document they took the one that came with it where you
  have one of that name, and the editor saved yours in the library, where it goes
  when that is fetched again. (#1011)

## [0.2.1] — 2026-12-25

A security release: a document from a library asks before it reads your files or your environment, or has anything sent to the web, and what you approved is what runs. A model's name can't have litellm send your key away unasked, and text in a prompt can't make Claude Code open a file. Upgrade if you run other people's documents, or use the `claude_code` or `pi` adapter.

**When you upgrade**

- Run `cof trust <document>` again for each library document that a script, a schedule, MCP or REST runs: it may ask once more, and there nobody can answer. Scripts can also name what it needs in `--allow-capabilities`, where `env` and `fs-read` are new. Your own documents run as before.
- `web_fetch` and `webhook` no longer log in with your `~/.netrc`. Use the `http` tool with a header instead.
- `cof run --last` and `electricity run --last` no longer repeat `--allow-capabilities`. Give it again, or run `cof trust` once.
- A JSON Schema in a document can't point to another file or address any more. Put what it needs under `$defs`.

**What's new**

- `if` and `while` can ask a decision model, with `mode: decision`.

### Added

- **`if` and `while` can ask a decision model: `mode: decision`.** The model
  answers a yes/no `question` about a `state` with a probability, and the
  condition is true when that is at least `threshold` (default `0.5`). It asks
  the server the `systemone` tool uses, with the same checks, needs no adapter,
  and counts as using that tool for allowlists, consent and generated plans. The
  number is on `meta.probability` and on the `decision` line of `--events`.
  `threshold` beside `if:` stays deprecated. On cof and electricity. (#1000)

### Changed

- **After upgrading, run `cof trust <document>` again for each library document that
  a script, a schedule, MCP or REST runs.** One that you approved before asks once
  more when it uses other files or library documents, or does something that needs
  consent now. Where nobody can answer, the run refuses and names that command. Or
  name what it needs in `--allow-capabilities`, where `env` and `fs-read` are new.
  Your own documents never ask for themselves. (#1004)
- `cof trust` covers everything that a library document uses, other library
  documents among them, and lists it. Each of those needed a yes of its own.
  (#1004)
- A library document looks for a `use: path:` in its own folder first. A file of
  the same name in the folder you ran it from was taken instead. (#1004)
- A library document that lets a `reflector` or an `inline:` child use a tool
  (`allow_tools`) is asked about that tool up front, instead of failing when the
  step runs, and `--allow-capabilities` holds for such a document even when its
  own text needs nothing. `embed`, `rerank` and `vector_search` need `network`, as
  they download a model, and a model from a local folder needs `python_eval`, as it
  can bring Python along. (#1004)
- `--last` no longer repeats `--allow-capabilities`, on cof and electricity: it
  approves one run, and a library document can have changed since. Give it again,
  or run `cof trust` once. (#1004)
- A library that only your own document names (its `runtime.library.sources`) is
  looked in before the run, so what it needs is asked for at the start and not
  refused midway. (#1004)
- The `azure-openai` adapter quotes a model's name in the address and takes no
  `..` for one, and `replicate` takes no name but `owner/name`: a `../` or a `?` led
  to another address on the same server. (#1004)
- A library document can't ask for a `comfyui` image's `url`, as that is where your
  ComfyUI is: use `image_output: base64`. An error of your model provider that such
  a document gets leaves out the address; `--verbose` shows you all of it. (#1004)
- `cof eject`, and `e` in the TUI, copy an entry of a library of yours to
  `./<name>.yml`, under the name it shows. It went to its path in the library, which
  could be `.github/workflows/`, for another program to run. (#1004)

### Fixed

- electricity took a literal `inline:` child for a generated document when a map
  in it had a key that isn't text, such as an unquoted `true:` in a question's
  `criteria`, and refused it what only its author may do. (#1000)
- A failed `systemone` call could leave the first part of the API key in the
  error text, the saved state and the events, when the server repeated the key
  right where its reply is cut short. On cof and electricity. (#1000)
- cof and its TUI show text that has something in brackets in it, such as
  `[/tmp/out]`, as it is. `cof run` stopped with a traceback on an error like that,
  the TUI closed, and with `--verbose` a tool's value like that failed its step.
  (#1004)
- `cof trust` takes a library document in JSON or TOON for one, as `cof run-library`
  runs those too. It took it for a project config. (#1004)
- `cof gen` keeps to `enabled_adapters`, `enabled_tools` and `enabled_plugins`. Its
  retries, which are on by default, dropped them. (#1004)
- In cof, some paths that had to stay in a folder could leave it by a link:
  `comfyui`'s `image_dir` and `http`'s `save_to` by one that can't be followed, and
  what `tar` and `zip` extract by one to a folder beside the `destination` whose name
  begins with the same letters. (#1004)
- **osi: the branch an `if` did not take no longer shows as running
  (preview).** While a named `if` ran, the Flow and the Tape showed the first
  step of its other branch as running too, and counted it in "2 Running". Now
  only the branch it took does, from the moment it decides, and until then no
  step of either branch. An `if` in an unnamed loop no longer shows the last
  pass's branch while it decides again. (#993)
- **A model-judged `while` no longer stops while its condition is still true.** Its prompt ended with a second question, "Should the loop continue?", and smaller models often answered that one with *no*. It now ends with what each answer does: *yes* runs the loop again, *no* ends it. A loop judged by a small model may run a pass more than before, up to `max_iterations`. `if` and `expect` are unchanged. cof and electricity (#994).
- **osi: a `reflector`'s planning step shows once (preview).** While a
  `reflector` ran, the Tape listed the planning step whose turn it was a second
  time, without a time, and counted it in "3 Running" and in the effects still
  to come. The Flow showed the `reflector` in place of the step that ran. (#998)

### Security

- **electricity treats a document from the library cache as somebody else's, as
  cof does (preview).** Run by its path from the cache directory, such a document
  counted as your own. Without anybody's consent it could run a program (from a
  plan it wrote at run time, from its `runtime:` settings, or by padding a tool's
  name with a control character), send a provider's API key to a server of its
  choice, and read files outside its own folder. It is now limited and needs
  consent for what it can do, in cof's words. (#1003)
- **A document from a library asks before it reads your environment, your files,
  or tells the web anything.** Such a document (`cof run-library`, a remote
  library source, a `use: ref:` child) already needed your consent to run a
  program, write a file or use a networked tool. It didn't to read an environment
  variable or a file, or to have the model's provider open an address: an image's,
  or one in a prompt's `params`. Together that could send an API key anywhere.
  `env` and `fs-read` are capabilities now, and what a prompt has the provider do
  on the web counts as `network`. Your own documents are not affected, apart from
  the library documents they use. On cof and electricity. (#1004)
- **What you approved is what runs.** A yes for a library document covers all that
  it uses now: its prompt files, the files and library documents it names, and its
  own profiles. When any of that changes, it asks again; a changed one ran under
  the old yes before. What only a template names, or what changes during the run,
  doesn't run in a document that you approved for something. A library document
  can't use what you approved for another one, and an `orchestration:` that the
  library resolves, or a `use: path:` into the library cache, asks as `use: ref:`
  does. (#1004)
- **A library document sees only its own.** The files it brings can't read a
  `{file: ...}` outside the folder they came in, even with a config file somewhere
  above it, or behind a link that can't be followed. In cof, a library that can hold
  links, such as a clone or an unpacked archive, read any text file of yours that
  way: by links that go in a circle, with Python before 3.13, and on macOS by a link
  that can't be read, with 3.13 and later. (The REST trigger could leave its folder
  like that, too.) A `ref:` leads to nothing outside your libraries: in cof, one with
  a `../` or a whole path in it ran any YAML file on your disk. Its templates don't
  see your settings, where your runs are saved or which files and folders you have, an
  error that it reads leaves out where your model provider is, and a profile that came
  with it doesn't say where a run is saved. (#1004)
- **Five tools did more than they say.** `web_search` read a local file when its
  `base_url` was one, and `rss` when a server's answer was that file's name.
  `web_fetch` and `webhook` sent the login that your `~/.netrc` has for an address,
  or for one that it leads on to: no tool uses that file any more, so where you
  relied on it, use the `http` tool with a header. `vector_search` runs Python that
  a store can hold (chromadb before 1.0), so it needs `python_eval` now. (#1004)
- **A model's name doesn't send your API key away unasked.** With the `litellm`
  adapter, a document could name a model that is an address, and some versions
  of litellm sent your key there: a Hugging Face token up to 1.61, and AWS
  credentials, a Bedrock API key among them, in every version we tried since
  1.67. A name with an address where AWS has a region is an error now. A library
  document whose model is a server's address needs consent for `network` and
  `env`, for `cof doctor --generate` too. If you ran somebody else's document with
  such a model, replace that key. (#1004)
- **What a document says is only text for your terminal.** A `report`, an error,
  the value that `--tail` prints or an entry in `cof list` could hold control
  sequences that hide a line or, in some terminals, fill your clipboard. cof, its
  TUI, electricity and osi's `--log` leave them out now, and what osi copies for
  you is one line without any. (#1004)
- **A prompt is only text for Claude Code.** With the `claude_code` adapter, a
  file that a prompt mentioned as `@path` was attached to it, although every tool
  is off, and a prompt that started with `/` could run one of your commands. Any
  text that reaches a prompt could do that: an issue, a mail, a web page. Neither
  happens now, on both engines, and the `pi` adapter tells a Claude Code behind it
  the same. For the `agent` tool, which reads files by design, see its docs.
  (#1004)
- **On Windows, a library stays in its cache.** A file in its repository with a `\`
  or a `:` in its name could be written anywhere you may write, as the library was
  fetched. It is refused there now. (#1004)
- **cof never fetches a schema.** A `$ref` to another address in a document's JSON
  Schema made cof open it, a local file too. It is an error now, as it was on
  electricity: put what the schema needs under `$defs`. The `xml` tool no longer
  reads a file that an XML text names, which it did with lxml before 5.0. (#1004)

## [0.2.0] — 2026-12-23

The first release with files to download: `cof` as a Python wheel, and previews of `osi` and `electricity` as single binaries.

**What's new**

- **See what a run is doing.** `osi` (preview) shows a run in the terminal while it happens: the Flow has its phases and when it will end, the Tape everything it did, the Signal where its tokens go, the Store what it has saved, and Runs every run at once. `cof tui` browses, builds and launches orchestrations.
- **Agents and more tools as steps.** The `agent` tool hands a step to a Claude Code or pi session. `mcp` calls any MCP server, and `postgres`, `surrealdb`, `service` and `cel` join the built-in tools. A tool or `use` step can retry and check its result with `expect:`, and a `finally:` block runs whatever happened ahead of it.
- **Pick up where a run stopped.** `cof run --resume` goes on from a failed or interrupted run, inside loops and `use` children too. `--events` writes every step as it happens.
- **Describe an orchestration, get a checked one.** `cof wizard` asks what it needs to know, `cof gen` drafts in one go, and both check what they write.
- **Spend where it matters.** Every prompt gets a complexity score, which can choose its model or split the work.
- **Libraries and profiles.** `use` and `cof run` take orchestrations from folders and GitHub repositories, and a named profile holds a run's models, inputs and storage.
- **`electricity` (preview)** runs many of the same documents without Python, and says so when it can't run one.
- **Safer defaults.** A project's configuration applies once you trust it, a document that isn't your own asks before it uses the shell or the network, and secrets stay out of what a run records.

**When you upgrade**

- State has three roots, `input`, `prime` and `runtime`. The other spellings are errors.
- The bundled orchestrations have their category in their name: `cof run learn/hello`.
- `mode: cel` is the real CEL language, and an expression that is wrong is an error, not `false`.
- A list or an object that a template inserts reads as JSON.
- Python 3.10 or newer.

### Added

- **`agents/wizard` — the orchestration that writes orchestrations.** A conversational agent that handles ONE turn of an interview (`interpret → ask-or-draft → validate → revise → gate`) and hands back a structured turn contract: `say` (what to show the human), `yaml` (the validated draft, `null` on a question turn), and `done`. The host drives the outer loop by re-running it with the accumulated `goal`/`conversation`/`draft` state — see [`docs/wizard.md`](docs/wizard.md) for the headless `api.run_orchestration` example and `scripts/wizard-chat` for a runnable driver. `done` is a deterministic gate (CEL + tool), not a model claim: it is true only when the model says it is finished *and* the draft passed validation, so the wizard cannot finish on invalid YAML.
- **`WIZARD_PRIME_V1`** in `core/primes.py` — a DSL cheat-sheet prime (seven primitives, naming rules, interface blocks, state paths, prompt types) with the same no-fences/no-markdown emission discipline as `REFLECTOR_PRIME_V1`.
- **`validate_yaml` tool provider — schema + compiler validation with no LLM.** Validates an orchestration document against `orchestration.schema.json` and then compiles it to catch what the schema cannot (duplicate sibling names, reserved `iter_N` names, unknown effect types). Returns `{ok, errors, yaml}`; an empty document is `ok: false` rather than an exception, errors are capped (`max_errors`, default 20) so they fit in a revision prompt, and `strip_fences` (default `true`) tolerates fenced model output. The echoed `yaml` is the cleaned text that was actually validated.
- **Library sources — `runtime.library.sources`.** `cof list / info / run / eject` now resolve names through an ordered registry of library sources instead of the curation manifest alone. Two source types ship: `curation` (the bundled library, behaviour unchanged) and `folder` (a directory of `*.yml`/`*.yaml`, scanned recursively, with metadata from an optional `manifest.json` or derived from the file — description from the leading comment block or first prompt template, inputs from `interface:`). Order is precedence: a bare name resolves to the first matching source and warns when it matched more than one; a source-qualified `"<source>:<name>"` reference (e.g. `cof run local:my_pipeline`) always resolves exactly. `cof list` gains `--source <name>`. **Zero-config is unchanged** — with no `sources` key the registry is curation-only, and `cof list` output (including `--json`) is byte-identical to before: the Source column and `source` key appear only when more than one source is configured. See [`docs/library-sources.md`](docs/library-sources.md).
- **`--config/-c` on `cof info` and `cof eject`**, matching `cof list` and `cof run`, so library sources can be pointed at an explicit config file.
- **TUI Doctor, Settings and Validate views** (`cof tui`). Doctor runs the same `check()` walk `cof doctor` runs, one row per adapter / tool plugin / runtime plugin, each row painted `checking…` until its result lands so a probe waiting on a socket never blocks the keyboard; missing dependencies are rendered as next steps ("Install ffmpeg and make sure it is on your PATH") rather than raw `env:`/`binary:`/`library:`/`host:` items. Its second panel — and the Settings view on its own — shows `resolve_effective_settings` flattened to one row per value with the layer each came from (cli / orchestration / config / default), passed through the credential redaction first. Validate takes an orchestration path and lists **every** problem at once, grouped by class (schema, allowlist, compile, cycle, preflight), where `cof check` stops at the first gate that trips. New public helper `circuitry.cli.runtime_shim.load_schema()`.
- **Named profile files — `cof run --profile <name>`.** `profiles/<name>.yml` supplies run-level `adapter`/`model` defaults, `inputs` merged into the initial state (CLI `-e` wins), and a per-effect `effects.<path>.model`/`.provider` overlay applied at compile time (frozen `*Definition` semantics preserved via `dataclasses.replace`). Discovery: `<orchestration_dir>/profiles/<name>.yml` (orchestration-scoped) wins over `<cwd>/profiles/<name>.yml` (project-level). Precedence: `CLI > profile > orchestration > project config > global config > default`. Validated against `src/circuitry/schema/profile.schema.json`; unknown effect paths fail with the list of valid paths. Recorded (redacted) at `runtime.effective_settings.profile`. `effects.<path>.enabled` and `persistence` are parsed/validated here but their runtime behavior is implemented by sibling tasks. See [`docs/profiles.md`](docs/profiles.md).
- **Live-network integration tests for the `cyberdiner` adapter** (`tests/integration/test_cyberdiner_live.py`) — one direct `generate()` call against a real expo, one full `run_orchestration` asserting `ok=True` and a redacted token in `runtime.effective_settings`. Marked `integration` and env-gated on `CYBERDINER_EXPO_URL` + `CYBERDINER_TOKEN`, so they skip cleanly (with a reason) everywhere else; CI's `-m 'not integration'` is unaffected.
- **[CyberDiner demo runbook](docs/cyberdiner-demo-runbook.md)** — copy-pasteable end-to-end demo: env setup, config generated from env (token never in YAML), `cof doctor` preflight, `cof run`, where the completion lands in state, and troubleshooting.
- **`cyberdiner` adapter — the CyberDiner job-queue broker.** Submits each prompt as a job to expo (`POST /beta/jobs`) and polls (`GET /beta/jobs/{job_id}`) until it reaches a terminal status, so the queue stays behind circuitry's synchronous `generate()`. `model:` selects a capability tier (`tier-1`…`tier-4`) rather than a provider model name. Configured via `runtime.adapters.cyberdiner` (`expo_url`, `token`, `default_tier`, `poll_interval_ms`, `timeout_seconds`) — the token belongs in config/env, never in an orchestration YAML. `check()` reports missing credentials and an unreachable host at preflight. Note: expo's `/beta` API is pre-stability and may change.
- **`learn/cyberdiner_hello`** — bundled example orchestration for the `cyberdiner` adapter (`cof info learn/cyberdiner_hello`).
- **`mcp` tool provider — call tools on external MCP servers.** Orchestrations can now invoke tools on any Model Context Protocol server (the client-side complement to `circuitry-mcp`). Servers are declared under `runtime.plugins.mcp.servers` with stdio (`command`/`args`/`env`) or streamable-HTTP (`url`/`headers`) transports; tool effects reference them by name (`params: {server, tool, arguments}`). `operation: list_tools` returns a server's tool catalog for runtime capability discovery. Server-side tool errors surface via `stderr`/`exit_code` rather than raising, matching the `http` plugin's policy. Credential fields are covered by the existing serialization redaction; `check()` reports missing stdio binaries at preflight.
- **`use` effect — `ref:` and `path:` fields.** `ref:` is a curation library lookup (slash-delimited, e.g. `utilities/critique`); `path:` is a filesystem path (absolute, cwd-relative, or parent-orchestration-relative).
- **`use` effect — opt-in full-namespace mode.** When neither `outputs:` nor a child `interface:` declares outputs, the entire child `prime` subtree is exposed at `prime.<use_name>.<child_effect>.value` (matches `dynamic` namespacing). The legacy `value: True` sentinel is removed in this mode.
- **Cycle detection** for `use` references, both at runtime (call-stack tracking by resolved path) and statically inside `validate()` (DFS over the static `ref:`/`path:` graph). Cycles are reported with the full path: `Cycle: A → B → C → A`.
- **Curation library** at `src/circuitry/curation/`, organised by category: `learn/`, `utilities/`, `patterns/`, `recipes/`, `agents/`. Replaces the flat `bundled/orchestrations/` and top-level `orchestrations/` mirror.
- **Consolidated `curation/manifest.json`** — single source of truth for `cof list/run/info/eject` AND per-entry documentation (intent, when_to_use, inputs, outputs, primitives, tags, difficulty). Replaces the separate `index.yml` + `manifest.json`.
- **`curation-manifest.schema.json`** — Draft-07 JSON Schema for the manifest, enforced by `tests/orchestrations/test_curation_metadata.py`.
- **`runtime.complexity` config block.** A validated, documented config surface
  for complexity-aware execution with three independent switches — `scoring`,
  `routing` and `decomposition` — all off by default. Malformed band tables,
  non-numeric thresholds, and unknown keys fail at config resolution with a
  message naming the offending path, and enabling `routing` or `decomposition`
  without `scoring` reports the missing prerequisite. The resolved block is
  exposed as typed settings on `EffectiveSettings.complexity` (via
  `circuitry.cli.complexity_config.resolve_complexity_settings`) and its winning
  layer is recorded in the effective-settings source table. See
  [Complexity Configuration](docs/complexity-config.md).
- **Deterministic complexity scorer.** `circuitry.core.complexity.score()` rates a
  prompt effect's complexity from seven mechanical signals — prompt size, distinct
  state references, `prompt_type`, output-schema shape, declared output size,
  structural position (nesting depth, loop body, reflector-generated) and an
  optional keyword-weight table. The function is pure: no adapter, no store, no
  config read, no clock, no randomness, so identical inputs always produce an
  identical number. Weights are an argument, not a config lookup. The result is a
  full breakdown rather than a bare number — every signal reports its raw
  measurement, the weight applied, its normalized value and its contribution in
  score points, and the contributions sum exactly to the total, so a surprising
  score can be argued with (`result.explain()` prints the table). Scores are
  normalized onto a fixed 0–100 range regardless of the weights, which keeps band
  tables portable. Prompts can be scored with a rendered prompt (`mode="rendered"`)
  or from the template alone (`mode="static"`, flagged `estimated=True`), and
  malformed input — unknown `prompt_type`, a non-mapping schema, junk weights —
  degrades to a warning instead of raising.
- **Complexity scores recorded on prompt effect state nodes.** With
  `runtime.complexity.scoring.enabled: true`, every prompt effect's state node
  gains `meta.complexity` — the score, the bounded range it sits in, and the
  per-signal breakdown (raw measurement, weight, normalized value, contribution
  and a one-line note) keyed by signal name. It is written in the same
  pre-dispatch meta block that records the resolved adapter and model, so the
  entry survives a failed effect: a prompt that errors still carries the score
  that explains how hard it was. Because `signals` is a mapping rather than a
  list, an orchestration can branch on its own difficulty from CEL —
  `state.prime.<name>.meta.complexity.score > 60.0`, or on any single signal's
  contribution. With scoring off no key is added at all — not `null`, not an
  empty object — so the state tree is unchanged from a build without the
  feature. Weights configured under `runtime.complexity.scoring.weights` are
  translated to the scorer's signal names, so `prompt_type`, `output_schema` and
  `structural_position` take effect rather than being discarded as unknown
  signals. See [Complexity Configuration](docs/complexity-config.md).
- **`cof score` — per-effect complexity preview.** Score a whole orchestration
  without running it: `compile_orchestration` freezes the entire effect graph
  before execution, so `cof score <orchestration>` walks that tree and prints a
  table of effect path, score, routing band (when a band table is configured)
  and the signals that dominated the number. `--json` emits the same data
  machine-readably, including each effect's full signal breakdown. Nested
  effects — loop bodies, both conditional branches, a reflector's authored
  prompts — appear under the same dotted paths a profile targets, and
  `--config`/`--profile` preview under exactly the settings a run would use
  (including a profile's disabled effects). The estimate is reported honestly:
  effects that do not exist at compile time — the ones a reflector plans at
  runtime, and a `use` effect's children — are listed as unscoreable *with the
  reason* rather than silently omitted, and the output states that the scores
  are static estimates measured against templates, so a runtime score computed
  against the rendered prompt will be higher wherever a template interpolates a
  large value. The command exits with a clear, actionable message when
  `runtime.complexity.scoring.enabled` is false.
- **`cof run --explain-routing`.** Prints one line per prompt effect the
  moment before it dispatches: score, the routing band it falls in (or a
  plain statement that routing is off), the model actually about to be used,
  and why — `explicit` when the effect names its own `model:`, `default`
  otherwise. Reads straight off the pre-dispatch meta block `meta.complexity`
  already lands in, so nothing is scored twice and nothing lags the effect it
  describes. Prints nothing when `runtime.complexity.scoring.enabled` is
  false, and is suppressed by `--quiet`/`--json` like the rest of a run's
  prose output. See [Complexity Configuration](docs/complexity-config.md).
- **`on_effect_start` runtime hook.** The counterpart to `on_effect_complete`,
  fired immediately before an effect dispatches with the same canonical dotted
  `effect_path` and the effect's state node — the resolved adapter and model,
  the rendered prompt, and the complexity score once scoring writes it there.
  Optional on the plugin Protocol, so plugins implementing only the completion
  half are unaffected. Embedded callers get it as
  `RunRequest.effect_start_observer`, alongside the existing `effect_observer`.
- TUI: the Run view draws a complexity score and band beside each prompt effect, populated from the `on_effect_start` hook so the score appears while the effect is running rather than after it lands. Selecting an effect in the state inspector shows the full signal breakdown, strongest signal first, with the signals that dominated the score marked. Effects with no score — non-prompt effects, or any effect when `runtime.complexity.scoring` is off — render as a dash or nothing at all rather than a blank cell, and a pane too narrow for the column drops the band name and then the whole column rather than squeezing the tree beside it.
- **The complexity router now picks the model.** With `runtime.complexity.routing.enabled: true`, each prompt effect's score resolves through the band table and that band's `model` is what dispatches — recorded on the node as `meta.model` with `meta.model_reason: router`, alongside the `meta.complexity.band` that explains it, and on the run as `sources["model"] == "router"`. The substitution happens at the single place a model is resolved (`resolved_model = defn.model or run_default` in `core/prompt.py`), so a routed model is the default model for the `provider`/`provider_fallbacks` attempt chain exactly as a hand-written `model:` would be. Model names pass through untouched — tier names for the `cyberdiner` adapter, real model names for local ones. Explicit choices always win: a per-effect `model:`, a profile effect override, and `--model` each short-circuit the router, which still records the band it declined to apply so a run can say what routing *would* have picked; `respect_explicit: false` is the documented opt-out that lets the router decide for every scored effect. A band table is now a sufficient model configuration on its own — with routing on and no `--model`/orchestration `model:`/`default_model`, the catch-all band becomes the run default instead of the run failing with "no model resolved". With routing disabled, model selection is byte-identical to before. Runnable demo in `docs/examples/routing/`.
- **Per-effect routing control in profiles.** `effects.<path>.routing` opts a
  single effect out of the complexity router (`false`) or pins it to a named
  band from `runtime.complexity.routing.bands` (a non-empty string), without
  touching the orchestration or the project/global config. Precedence: this
  effect's own `model` (or a locked run default) still beats a pin; a pin
  still beats the router's own score-based choice. A pinned band name that
  isn't in the run's routing table fails the run before anything dispatches.
  See [Per-Effect Routing Control](docs/profiles.md#per-effect-routing-control).
- **Per-run overrides for the three complexity switches.** `cof run --scoring/--no-scoring`, `--routing/--no-routing`, and `--decompose/--no-decompose` force `runtime.complexity.{scoring,routing,decomposition}.enabled` on or off for a single run, ranking above `--profile` and the orchestration/config the same way `--adapter`/`--model` do (`sources["complexity.<switch>"] == "cli"`). Each flag only flips its own switch's `enabled` field, so `--routing` alone reuses whatever band table is already configured. Enabling routing or decomposition by flag without scoring on raises the identical prerequisite error the config path raises. `--no-routing` also beats a `--profile` per-effect `routing` pin (#148) — a run-level "off" is authoritative, so a pinned effect doesn't quietly keep routing on. `--last` stashes and replays all three. The TUI's Run view gets matching tri-state (default/on/off) dropdowns for the same switches, so a launch from the TUI behaves identically to the equivalent flags.
- **`cof info` shows the resolved complexity settings and where each value came from.** The three switches (scoring/routing/decomposition), the routing band table (ordered, catch-all marked), the decomposition threshold, `max_depth`, and `on_failure` now render with their winning layer — config / orchestration / cli / default — extending the same `sources` provenance `resolve_effective_settings` already tracks for model/adapter (#151). `cof info` gains `--profile`, `--scoring/--no-scoring`, `--routing/--no-routing`, and `--decompose/--no-decompose` to preview how a run would resolve without actually running it, and `--json` carries the same `{value, source}` pairs for scripting.
- **`docs/routing.md`.** The definitive reference for the complexity router: every scoring signal and its default weight (including the built-in `keywords` phrase table that applies even when `scoring.keywords` is left unset), the band table format with its ordering rules, catch-all requirement, and inclusive-`max` boundary condition, the full model precedence ladder and where the router sits in it, the three switches and their scoring prerequisite, and a worked example reproducing `docs/examples/routing/triage.yml` under both bundled band tables. It states plainly what the scorer cannot see — a static `cof score` preview measures the template, not the rendered prompt, and can score *lower* than a `--dry-run` render when a downstream reference to a not-yet-executed effect drops a keyword match — and cross-links `docs/complexity-config.md`, `docs/score-command.md`, and `docs/profiles.md` rather than duplicating them.
- **Bundled decomposition planner (`agents/decompose`).** Takes one over-complex
  prompt and returns an orchestration that does the same job as a fan-out over
  the natural units of the work plus a single merge step. Planning is one prompt
  effect (`plan`), so pointing it at a purpose-built planner model is a profile
  key rather than a rewrite; the emitted YAML is checked with the `validate_yaml`
  tool and revised in a bounded loop, and the same loop enforces the chunk budget
  from `runtime.complexity.decomposition.max_chunks` — an over-wide fan-out is
  revised even when it validates. The merged result is always exposed at
  `prime.merge.value`, reported as `result_path` so callers need not hardcode it,
  and `done` is a CEL gate over validity and chunk count rather than the model's
  own verdict. Tests measure the simplification with the `core.complexity` scorer
  instead of assuming it: every emitted chunk, and the merge step, must score
  below the source prompt.
- **Runtime decomposition.** With `runtime.complexity.decomposition` enabled, a
  prompt effect whose complexity score strictly exceeds `threshold` is no longer
  dispatched as one over-complex call: the bundled planner (`agents/decompose`)
  runs in an isolated store, its emitted orchestration is validated (schema,
  chunk budget, merge contract) before anything runs, and the validated fan-out
  executes as a state-isolated child — same cycle guard and namespaced
  live-observability as a `use` child — with the merged result written back at
  the *original* effect's state path, so downstream `{{prime.<name>.value}}`
  references resolve unchanged. Recursion is bounded by `max_depth` (threaded
  through nested decompositions; at the ceiling the effect routes up to the
  routing table's catch-all model, or runs as-is when routing is off), and the
  attempt is recorded at `meta.decomposition` (outcome, depth, chunk count, the
  plan). Planner failure, an invalid plan, and child execution failure are
  governed by `on_failure`: `route_up` (default) falls back to running the
  original prompt — so a decomposition attempt can never turn a working run into
  a failed one — and `fail` propagates; no failure path leaves partial state at
  the original path.
- **`cof run --decompose-out <dir>`.** Persists every triggered decomposition's
  generated orchestration to disk, one file per effect, named
  `<run_id>__<effect_path>.yml` — deterministic and collision-free across
  effects, loop iterations, and runs. A written file is the planner's emitted
  YAML verbatim, headed by a comment block naming the run, effect, and outcome,
  and is itself a valid orchestration `cof run` can execute standalone. Plans
  that failed validation or child execution are written too, headed
  `# status: failed` with the recorded error, since those are the ones worth
  reading; the planner-failure and depth-ceiling paths never reach an emitted
  document and have nothing to write. `meta.decomposition` already carried the
  plan — this is a disk-writing layer on top of that existing record, not a
  second copy of it.
- **`cof wizard`** drives the wizard conversation (`agents/wizard.yml`)
  headlessly — clarifying questions, then a validated draft — through the
  same host code the TUI Chat view uses (`circuitry.tui.wizard_host`), so
  both hosts produce identical artifacts from identical input. Turns come
  from `--reply FILE` or plain stdin, so it needs no TTY; the draft goes to
  `--out`, into `--library`, or to stdout. Resolution goes through
  `wizard_path()` → `resolve_bundled()` — the same packaged-`curation/`
  mechanism `cof check` uses — so it works from an installed wheel with no
  repository checkout present. This is distinct from `cof gen`, which drives
  the single-shot `agents/meta_orchestrator.yml`; each command's `--help`
  now says what it drives and points at the other.
  `scripts/wizard-chat`, which only ever worked from a checkout, is now a
  thin wrapper over `cof wizard`.
- `cof run --profile-from-state <state.json>` reconstructs and applies the profile recorded at `runtime.effective_settings.profile`, so a past run's profile can be reproduced from that record alone — without the original `profiles/<name>.yml`, which may have changed or be gone. A record redacted for secrets refuses to reconstruct, naming the redacted field(s), rather than silently replaying the `***REDACTED***` sentinel as a real value.
- **mongodb persistence backend is now exercised against `mongomock`, not just a hand-written fake.** `tests/core/test_mongodb_persistence_mongomock.py` round-trips through `mongomock`'s real `pymongo`-shaped API (`MongoClient`, `replace_one`, `find_one(sort=...)`, its `OperationFailure` hierarchy), asserting the same document shape (`run_id`, `ok`, `error`, `created_at`, `state`) the `jsonl-file`/`sqlite` backends' round-trip tests assert, that an auth failure surfaces as a `RuntimeError` the way the other backends surface theirs, and that the connection string never reaches a persisted document. `mongomock` is a dev-only, pinned dependency (`requirements-dev.txt`) and runs entirely in-memory, so `pytest -q -m 'not integration'` stays fast and database-free. The prior fake-based unit tests are unchanged and remain the fast baseline layer.
- **`out` as a profile key.** A named profile can now set a default `--out`
  path (`out: runs/result.json`), closing the gap where `--out` was
  documented as a profile-reachable persistence target alongside
  `mongodb`/`sqlite`/`jsonl-file` but had no profile key. Precedence is
  `--out` flag > profile `out:` > default (no file written), matching every
  other profile-overridable setting; relative paths resolve against the
  working directory, exactly like the `--out` flag does today. It stays a
  separate top-level key rather than a `persistence.backend` value — unlike
  the three backends, `--out` has no read-back/`load_latest_state` side, so
  it isn't itself a persistence backend. See
  [`docs/profiles.md`](../docs/profiles.md#precedence).
- **`prime.<loop>.last` — the last-iteration spelling in the loop grammar.**
  After a named loop completes, `prime.<loop>.last.<step>.value` (and deeper
  field paths) resolve against the final *completed* iteration's node — same
  shape as `iter_<N>`, without having to guess an `N` that is unknowable for
  `while` loops and data-dependent `each` loops. Passes that errored under
  `on_error: continue`/`break` are skipped in favor of the last one that
  finished, and a zero-iteration loop writes no `last` key, so reads fall
  through exactly like a missing `iter_<N>`. In-body or in-condition use
  lint-warns on the validation warnings channel (it resolves to the previous
  pass at best — `prime.<step>.value` is the current pass). The
  `patterns/critique_refine_loop` pattern's `final` step now reads
  `prime.review.last.refine_step.value.refined` — the last refinement, where
  it previously pinned `iter_0` (the first) as a workaround.
- **Reflector planning language is now constrained to ASD-STE100 Simplified Technical English.** `REFLECTOR_PRIME_V1` gains a `=== LANGUAGE: SIMPLIFIED TECHNICAL ENGLISH ===` section teaching short, imperative, unambiguous sentences (one instruction per sentence, active voice, a 20/25-word procedural/descriptive ceiling, no vague verbs, no noun clusters over 3 words, articles never dropped) — applied to the plan's own text and to every generated effect's `template`. The worked example inside the prime is rewritten to imitate this register. A custom `prime_template` opts out of the constraint; `docs/orchestration-reference.md` documents the override.
- **The Guidebook — `docs/guidebook/`.** The README is now the short tour (install, first run, mental model, repository layout), and the exhaustive tour moves to a fourteen-chapter guidebook in three acts — Basics (Prompt, Dynamic, State, Configuration, Errors), Cybernetics (If, Loop, Reflector), and the machine in the world (Composition, Complexity, Decomposition, Surfaces, Tools and persistence, the whole meal) — plus the formal grammar as an appendix. One dinner-party example runs through every chapter. Every YAML block in the guidebook is executable doctrine: `tests/docs/test_guidebook_examples.py` validates each positive example with the compiler and proves each anti-pattern marked ✗ fails validation (or, marked ⚠, produces the advertised warning). `scripts/build-guidebook.py` assembles the chapters into `docs/guidebook/circuitry-guidebook.pdf` and `.epub`, both committed. `docs/index.md` is rewritten as the documentation map.
- `surrealdb` tool plugin: run SurrealQL (`query` with bound `params`) and record operations (`select` / `create` / `upsert` / `delete`) against SurrealDB from an orchestration. Connection settings come from `runtime.plugins.surrealdb` (`url`, `namespace`, `database`); credentials are read from the environment only (`SURREAL_USER` + `SURREAL_PASS`, or `SURREAL_TOKEN`) so they never reach `runtime.effective_settings` or persisted state. `cof doctor` reports readiness (`library:surrealdb`, `env:SURREAL_*`, `host:<url>`). Install with `pip install circuitry-cof[surrealdb]`. See [docs/plugins/surrealdb.md](docs/plugins/surrealdb.md).
- **`learn/surrealdb_roundtrip` curation example.** Create a record with the
  `surrealdb` tool, select it back by the id `create()` returned, and assert
  equality deterministically — the raw SDK responses are reduced to a
  comparable `{name, score}` view with the `json` tool, then compared with
  `if`/CEL. No LLM involved; run it with
  `cof run learn/surrealdb_roundtrip -e name=Ada -e score=10`. The
  `docs/plugins/surrealdb.md` doc page (added in #181) is now linked from the
  README tool table.
- **`surrealdb` runtime plugin.** `circuitry.runtime_plugins.surrealdb` persists
  each run as a `runs` row plus one `effects` row per effect — the same
  run/effect shape as the SQL B-prime schema, written through SurrealQL via the
  official SDK rather than a DBAPI cursor (the same driver-model split as the
  bundled `clickhouse` plugin). `environment: prod` omits `effects.raw`
  (full provider responses) under the same `store_raw` cascade as the SQL
  dialects; connection/auth (`SURREAL_URL` / `SURREAL_NAMESPACE` /
  `SURREAL_DATABASE` / `SURREAL_TOKEN` or `SURREAL_USER` + `SURREAL_PASS`)
  mirrors the `circuitry.plugins.surrealdb` tool plugin's conventions. Install
  with `pip install circuitry-cof[surrealdb]`; documented in
  `docs/runtime-plugins.md`.
- **A loop's `each.as` binding and iteration index are now readable from `mode: cel` conditionals, matching what Mustache templates already see.** Inside an `each` or `while` loop's own body, `state.<as_name>` (the loop's own binding — not visible outside that loop) and `state.iter.index` (the current 0-based iteration count) are legal `state.<key>` reads for `if`/`while` CEL expressions; every other `state.<key>` is still a hard error at `cof check` time, named in the error message alongside whatever names an enclosing loop *did* declare. Nested loops shadow the same way Mustache already does — an inner loop reusing an outer loop's `as` name reads the inner binding inside the inner body, and the outer binding again once back in the outer body. See `docs/orchestration-reference.md`'s CEL scoping table and `learn/cel_showcase.yml`'s `filter_scores` loop for a runnable example.
- **`params_json` for `tool` effects.** A sibling of `params:` whose value is a
  Mustache template rendered to text and then parsed as JSON, deep-merged over
  `params:`. Lets a tool call (e.g. `mcp` `arguments`, `surrealdb` `data`)
  receive a runtime-built array or nested object instead of only
  Mustache-rendered strings and statically written YAML.
- **`use` inputs by reference, and an opt-in complete record of composed runs.** A `use` input written as `{from: <path>}` passes the value at that path unchanged (array, object, number, boolean) instead of Mustache-rendered text; the path is rooted at `input.`/`prime.`/`runtime.` or at an enclosing loop binding, and `cof check` rejects anything else. With `runtime.state.record_children: true`, each `use` node keeps its child's effects in the final state (as `--live-state` shows them, at every depth, including a failed child's partial record), so a run's `--out` file holds the whole run. Every `use` node now also records `meta.inputs` (what the child received) and `meta.orchestration_sha256` (SHA-256 of the child's YAML). (#218)
- **TUI library browser (`cof tui`, key `1`)** — category tree, entry list and a detail pane rendering the curation manifest (intent, when_to_use, inputs/outputs, primitives, backends, tags, difficulty, example). `/` searches name, intent and tags across the whole library with ranked fuzzy matching and a written-out empty state; `e` ejects the YAML to the current directory, writing the same bytes as `cof eject` and asking before overwriting an existing file. Documented in [`docs/tui.md`](docs/tui.md).
- **`binary` and `env` config for binary-wrapping tool plugins.** `runtime.plugins.<name>.binary` (absolute path, `~` expanded) selects a specific executable, replacing the `PATH` search — for `imagemagick` and the other 17 `GenericSubprocessTool` plugins (`awk`, `docker`, `exiftool`, `gh`, `git`, `kubectl`, `linter`, `mediainfo`, `ocr`, `pandoc`, `ping`, `pytest`, `ripgrep`, `sed`, `7z`, `traceroute`, `yt_dlp`) plus `ffmpeg`. `runtime.plugins.<name>.env` merges process environment variables over the inherited environment. Both are unset by default (no behaviour change); a configured `binary` that doesn't exist or isn't executable fails the tool and `cof check`/`cof doctor` with a message naming the setting and the path, and each tool node's `meta.binary` records the resolved absolute executable. See [docs/plugins/binary-tools.md](docs/plugins/binary-tools.md). (#222)
- **Tool params by reference.** A leaf anywhere inside a tool effect's `params` (any depth, in objects and lists), `{from: <path>}`, passes the native value at that path — typed, never Mustache-rendered — the same contract as a `use` effect's by-reference `inputs`: the same scope (state namespaces, an enclosing loop's bindings, `prime.<loop>.prev`) and the same compile-time rooting check at `cof check` time. An unresolved path is a hard error naming the param's own path, unless the leaf also carries `default: <value>`. `params_json` stays the way to pass a literal one-key `{from: ...}` object. A security-sensitive param a plugin treats as its own allowlist (the `shell` plugin's `allowed_commands`) never accepts `{from: ...}` — as the whole value or as a list item — at `cof check` time or at run time; only a literal list of strings is honoured there, same as before this change.
- **`prime.<loop>.prev.<step>.value`: read the previous pass from inside a
  named loop's body.** Previously a named loop's body had no spelling for
  "the pass before this one" — `{{prime.<step>.value}}` is the current
  (not-yet-written) pass, and `last`/`iter_<N>`/`collected` only resolve
  after the loop completes. `prev` (and `.meta`) works for both `each` and
  `while`, in chain flow; it is absent (not an empty node) on the first
  pass, so a template renders it empty and CEL's `has()` reads false. A
  `flow: tree` body referencing it is a `cof check` error, since tree
  passes run in parallel and there is no previous one. Nested loops: each
  loop's `prev` is its own.
- **TUI Run view — the run launcher** (`cof tui`, key `2`). Picks an orchestration from the local filesystem (cwd and `./orchestrations/`) or the bundled curation library, reads its `interface.inputs` and generates a typed form (required marker, declared type, `description` as hint, `default` prefilled), validating every value to its declared type before anything launches. Adapter and model dropdowns override resolution for that run only, via the new `RunRequest.adapter_override` / `RunRequest.model_override` fields, which occupy the `cli` tier of `resolve_effective_settings` (so they rank above a profile and above the orchestration's own `adapter`/`model`). The run executes `runtime_shim.run` on a worker thread with `skip_preflight=False`; its `state_observer` is pure — it deep-copies each snapshot and never writes back, so a TUI-driven run ends in the same state as a plain `cof run`. `Ctrl-X` cancels cooperatively through the runtime's ordinary error path. See [`docs/tui.md`](docs/tui.md).
- **`cof init` gets a non-interactive mode.** `--yes` (plus `--adapter`,
  `--adapter-url`, `--model` to override any default) accepts the defaults
  without prompting, for scripted/CI use.
- **`cof gen --live-state`** mirrors the run's own live state JSON during
  generation, matching the flag `cof run`/`cof wizard` already have — the
  previous `--out` wrote this instead of the generated orchestration (see
  `258.changed.md`).
- **TUI Run view — the live execution view** (`cof tui`, key `2`). The Run screen now splits into setup on the left and the run itself on the right: an effect tree mirroring the orchestration's structure, drawn from the plan the moment you pick a file and then filled in live from the run's events. Each row carries a status glyph (`·` pending, `◐` running, `✓` done, `✗` failed, `⊘` compiled out), its elapsed time and its `tokens_sent`/`tokens_received`; failures print inline with the `on_error` policy that decided what happened next. Loops grow `iter n` children as they iterate, conditionals collapse to the branch they took, and `flow: tree` siblings show as running together. A footer bar aggregates the run: tokens both ways summed over every effect's `meta`, wall-clock elapsed, and effects finished out of total. Repaints are coalesced onto a 10 Hz tick, so a chatty run never starves the input queue. New `RunRequest.effect_observer` exposes the per-effect completion hook (`(effect_path, effect_node)` — the same payload runtime plugins receive from `on_effect_complete`) to in-process callers alongside, not instead of, configured plugins; `RunSession` forwards it as `on_effect`. The overlay model lives in `circuitry/tui/execution.py` and imports no Textual. See [`docs/tui.md`](docs/tui.md).
- **`cof --version`** now works alongside the existing `version` subcommand.
- **TUI Runs view — the state inspector and `--last` replay** (`cof tui`, key `4`). Browse a run's state like a filesystem: a collapsible tree over the state dict (`prime` first), each row previewing its value by type, and a detail pane carrying the selected node's dot-path, the `meta` of the effect it belongs to (status, adapter, model, `tokens_sent`/`tokens_received`, created/completed with elapsed, error) and the value in full — verbatim for strings, pretty-printed for structures, which is how a truncated row is expanded. `y` copies the dot-path exactly as a template would write it (`prime.over_items.iter_0.handle.value`), so a value found here pastes straight into `{{…}}`. Three sources feed the same tree: **live** — runs publish snapshots into a store the app owns (not the screen), so a run launched from the Run view keeps updating the inspector after you navigate away, and the view polls rather than blocks, so watching never slows the run; **post-run** — the same store once the run lands; and **file** — a JSON document saved earlier with `--out` or `--live-state`, opened by path, with a written-out error state for a missing, oversized, non-object or half-written file instead of a traceback. `Ctrl-R` replays the last `cof run` from the arguments stashed in `~/.config/circuitry/last-run.json` (now owned by the new `circuitry.cli.last_run`, shared with `cof run --last`) through the same run session the Run view uses — refusing, as the CLI does, to replay a run whose `-e` values were redacted, and never rewriting the stashed `--out`/`--live-state` files. `runtime.effective_settings` is shown exactly as stored, already redacted on the way in. The model lives in `circuitry/tui/inspector.py` and imports no Textual. See [`docs/tui.md`](docs/tui.md).
- **Loop progress, ETA, and run totals.** A running named loop carries
  `meta.progress` = `{done, total, elapsed_s, eta_s}` — `total` is the
  collection length for `each` loops and `max_iterations` (or `null` when
  uncapped) for `while` loops, published pass by pass alongside the rest of a
  running loop's state. In a normal interactive run (`--verbose`, a real TTY,
  never under `--quiet`/`--json`), one updating status line shows the
  currently-running loop's progress (`shots 7/32, ~4 min left`,
  `attempts 2/3`). At the end of a run, `state.runtime.last_run.totals`
  records wall time, effects run, tokens sent/received across every attempt
  (including retries and fallbacks), and cost when some effect reports one —
  printed as one summary line after `Run succeeded` in the normal display.
- **`finally:` cleanup blocks.** The document root and any `dynamic` effect
  can now carry a `finally:` list of cleanup effects, run after the main
  `effects` complete — on success, on failure, and best-effort on a
  Ctrl-C/cancellation — always sequentially regardless of the enclosing
  `flow`, seeing state as it stands. A `finally` failure never hides the
  main `effects`' own failure (reported as-is, with the `finally` failure
  added as a second note, `meta.finally_error`); on an otherwise-successful
  run, a `finally` failure fails it too, unless that `finally` effect has
  its own `on_error: continue`/`skip`. A `use` child's own root `finally:`
  runs when the child finishes. Replaces the former workaround of marking a
  cleanup step's predecessor `on_error: continue` just to guarantee the
  cleanup always ran.
- **`retries` and `expect:` on `tool` and `use` effects.** `tool`/`use` now
  accept `retries: {max_attempts, backoff_ms}` — same shape, default and
  exponential-backoff-with-jitter curve as a prompt's. An HTTP-family tool
  (`http`, `web_fetch`, `webhook`, `linear`) classifies a failure by status
  the way an adapter dispatch does (429/408/5xx retryable, any other 4xx
  not); every other (process) tool retries on any failure. A `use` retry
  re-runs the whole child orchestration from scratch. `expect:` adds an
  output check run after a successful attempt — either a CEL expression (a
  bare string is shorthand for `{mode: cel, expr: <string>}`) over the
  effect's own `value`/`meta` plus `state`, or `{mode: model, template:
  ...}`, which asks yes/no like a model-mode `if` on the run's own
  adapter/model and records its tokens. A false or unreadable expectation
  fails the attempt with `expect failed: <expr or template summary>`, after
  which `retries`/`on_error` apply; the outcome lands at `meta.expect`.
- **Run-wide concurrency limits.** `runtime.max_concurrency` caps how many `tool`/`prompt` effects dispatch at once across a *whole* run — every tree loop, parallel dynamic and `use` child now shares one pool, not just its own container's fan-out. `runtime.concurrency_groups: {name: N}` adds named resource-group caps on top of it; a leaf effect joins one with its own `group: <name>` field. Only `tool`/`prompt` ever hold a slot — `cof check` rejects `group:` on a container (`dynamic`, `loop`, `use`, `if`, `reflector`) and rejects a `group:` naming something `runtime.concurrency_groups` doesn't define. A blocked effect shows `meta.waiting_for` (`"global"` or the group name) in `--live-state` and the verbose CLI output while it waits (#274).
- **Effect enable/disable semantics — `effects.<path>.enabled: false`.** A profile can switch any named effect off for a single run. A disabled effect is not executed; its node is written as `{value: null, meta: {disabled: true, created_at, completed_at}}` — deliberately the shape `on_error: skip` leaves behind, so downstream handling is uniform — and `on_effect_complete` still fires, so observability sees the skip rather than a gap. Disabling a container (`dynamic`/`loop`/`conditional`/`reflector`) disables its whole subtree; a disabled `loop` `collect` target is omitted from `collected` rather than padding it with nulls; templates referencing a disabled node render empty and CEL conditions that test for a value evaluate `False`. A conditional's `if` and a loop's `while` are conditions, not effects: targeting `<name>.if` / `<name>.while` / `<name>.condition` fails profile validation with an error naming the container to disable instead. The flagship use is turning agentic planning off for a run (`my_reflector: {enabled: false}`). Runs without `--profile` are unaffected — `enabled` is never set from orchestration YAML. See [Disabling Effects](docs/orchestration-reference.md#disabling-effects).
- **Persistence target via profile — `persistence:` selects the run's backend.** A profile's `persistence:` block configures the backend for that run through the existing `build_persistence_backend` path, so the run snapshot lands in the chosen store and a later run rehydrates from it. Two new state-persistence backends join `sqlite`/`postgres`: **`jsonl-file`** (stdlib append log — one JSON record per run, latest-record load-back) and **`mongodb`** (`pip install circuitry-cof[mongodb]`; one document per run keyed by `run_id`). `sqlite` now also accepts `path` as an alias for `db_path`. Precedence: `profile > orchestration runtime.persistence > project config > global config`, recorded at `runtime.effective_settings.sources.persistence`; the profile block *replaces* rather than merges with lower layers, and `enabled` defaults to true for a profile-supplied block (`enabled: false` opts a profile out of a config-configured backend). No `persistence:` block → behavior unchanged. Mongo URI credentials are redacted in `runtime.persistence`, `runtime.effective_settings.runtime`, and the recorded profile content; an unreachable backend fails with the same actionable error the runtime-config path produces. `--out` remains orthogonal. See [`docs/profiles.md`](docs/profiles.md#persistence).
- **TUI Profile editor (`9`)** — build named profiles without YAML surgery. Pick an orchestration, and it is compiled through the validate-only path and rendered as an effect tree: every effect gets a provider/model picker (configured adapters and their models, with a free-text fallback) and an enabled toggle, with reflectors flagged and containers noting that an override reaches their whole subtree. Panels cover run-level `adapter`/`model` defaults, `inputs`, and the `persistence` target (backend dropdown plus that backend's keys). Save, duplicate and switch named profiles into `<orchestration_dir>/profiles/`, with a dirty-state indicator and confirm-on-leave; `Ctrl-R` hands the orchestration and profile to the Run view pre-loaded. Overrides naming effects the orchestration no longer defines are listed as orphans with a one-key cleanup (`Ctrl-O`), and toggling a conditional's `if` or a loop's `while` is refused in the profile validator's own words.
- **HTTP-family tool failures now include a bounded excerpt of the response
  body.** `http`, `web_fetch`, `webhook`, and `linear` previously failed a
  4xx/5xx response with only the status line (e.g. `HTTP 400: Bad Request`);
  the response body — where a provider's own validation reason usually lives
  — was only kept in `meta.raw.body`. The failure message now appends the
  JSON `error`/`message`/`detail` field when present, otherwise the first
  ~500 characters, redacted the same way `meta.raw` is.
- **The curl-based adapters now honour a provider's `Retry-After` header.**
  Previously only litellm (whose SDK exceptions carry response headers) could
  supply one, so a 429/503 from openai, anthropic, ollama, watsonx, replicate,
  or an OpenAI-compatible provider always backed off by guess. `run_curl()`
  now captures the header via `--write-out`'s `%{stderr}`/`%header{...}`
  (curl >= 7.84; older curl falls back to the computed backoff cleanly),
  without putting anything on argv or in a temp file, and hands it to the
  structured error `adapters/_retry.py` already builds from curl's exit
  code/stderr.
- **TUI Chat view (`8`) — build an orchestration by talking to it.** A light seed form (name, category, one-line goal) opens a conversation with `curation/agents/wizard.yml`: every message re-runs the wizard on a worker thread with the accumulated transcript and draft, its reply lands in the conversation, and its YAML lands in a side pane with a live verdict from the same validator `cof check` runs — green tick or the error list. A green draft saves to a file, or into the local library as `<category>/<slug>.yml` plus a generated `manifest.json` entry that passes the curation manifest schema, so `cof run <name>` finds it. An invalid draft cannot be saved by any route. `Ctrl-S` / `Ctrl-G` / `Ctrl-R` (or `/save`, `/library`, `/run`) save and hand the saved file to the Run view via `app.pending_run`. The view never touches an adapter itself — it drives `api.run_orchestration`, which now takes an `adapter=` argument so a host (or a test) can supply its own.
- **`cof run --resume`.** Continue an interrupted or failed run of the same
  document from its saved state: `cof run --resume last`, `--resume
  <run-id>` (looked up in the orchestration's configured
  `runtime.persistence` backend), or `--state <file> --resume <anything>`.
  An effect that already finished without error is skipped and its state
  reused — no new adapter/tool call; the first unfinished or failed effect,
  and everything after it in the same chain, reruns — positionally, so a
  later node that merely looks finished (a stale leftover, or one written
  after an absorbed `on_error` failure) reruns too rather than being
  trusted. A named loop in chain flow resumes at its first unfinished pass,
  keeping the finished passes, by its own record of which passes actually
  completed rather than guessing from the saved node. A `flow: tree`
  dynamic's children are each skipped independently. A run interrupted by
  Ctrl-C/SIGINT is caught the same way a crash is, so it leaves a usable
  `--out`/`--last`/persistence record to resume from too (exits `130`).
  Refuses a document that changed since the saved run, or one with no
  recorded content hash at all, unless `--force`; refuses
  silently-inherited inputs on the run-id path unless `-e` names every one
  of them again (#270).
- **`config.example.json` and `.env.example`.** Two example files ship in the
  package (`bundled/examples/`, in the wheel — `cof setup` prints the
  installed path after writing `config.json`/`.env`) and are linked from the
  configuration guide and reference: `config.example.json` shows the
  documented config keys — adapters, `runtime.plugins.shell.allowed_commands`,
  persistence, `max_concurrency`/`concurrency_groups` — with realistic
  placeholder values, and `.env.example` lists every credential/endpoint
  environment variable a hosted adapter or tool plugin reads, one per line
  with a comment, placeholder values only (a storage or observability
  runtime plugin's own env vars are documented per plugin in the Runtime
  Plugin Catalog instead).
- **`scripted` model adapter.** A no-network, deterministic adapter for
  testing orchestrations — the conformance suite's own foundation
  (`electricity/DESIGN.md` §12). It answers every model call — a `prompt`
  effect, a `tool`/`use` effect's `expect: {mode: model}`, an `if`/`while`
  effect's own `mode: model` condition — from `runtime.adapters.scripted.replies_file`,
  a YAML or JSON file keyed by the calling effect's own state path
  (`prime.review`, `prime.shots.iter_2.describe` — stable across a *named*
  `flow: tree` loop's or dynamic's concurrent branches, unlike call order;
  an unnamed loop/dynamic's concurrent calls still share one path, matched
  in arrival order). A reply is text
  plus token counts, or one of a fixed set of named error kinds that map onto
  the runtime's own retry classification, so retries and fallback chains
  script the same way they do against a real adapter. Replies for one path
  are consumed in order, covering a retry or an `expect:` re-ask against the
  same effect. An unmatched call fails naming the path; replies left unused
  at the end of a run are exposed via `ScriptedAdapter.leftover_replies()`
  for a test harness to fail on, without changing the run's own state. The
  file format is specified in `electricity/docs/spec/scripted-replies.md` so
  electricity's own scripted adapter can read the identical file.
- **Conformance suite.** `tests/conformance/` runs the Python engine fresh on
  a set of small, model-free documents and compares the result with a
  committed `expected.json` under a shared normalizer (timestamps, run ids,
  durations, and machine-local paths normalized; Circuitry's own error
  messages compared byte-for-byte). Each case names the spec section or
  issue it covers (`spec_case` in its `case.json`).
  `scripts/generate-conformance-cases.py --check` is now part of the
  verification gate and fails when a committed expected state is stale. An
  electricity runner exists alongside it, invoking the `electricity` binary
  per case and skipping with a clear reason when its document uses content
  this preview doesn't support.
- **`pi` and `claude_code` adapters: model calls through a coding-agent CLI's
  own login.** `adapter: pi` runs `pi -p --mode json` and `adapter:
  claude_code` runs `claude -p --output-format json` for one completion with
  the CLI's own tools off and no session saved, so a `prompt` effect can use a
  Claude subscription (or any provider pi is logged in to) instead of an API
  key. `claude_code` also passes `--strict-mcp-config`, so none of the
  user's MCP servers start. `prompt_type: json` works on both; on
  `claude_code` the effect's `schema` goes to the CLI as `--json-schema`
  (wrapped in an object when its top level is not one). Tokens land in
  `meta` and the CLI's reported cost in the new `meta.cost_usd`, which
  `runtime.last_run.totals.cost_usd` now sums. For adapter authors:
  `GenerateResult.cost_usd` is where an adapter reports that cost, and
  `GenerateOptions.json_schema` carries a JSON prompt's `schema` to an
  adapter that can ask its provider for matching output. The CLI runs in its own process
  group (a timeout or a cancelled run stops everything it started) and in an
  environment without the parent-session variables of a surrounding pi or
  Claude Code session and without `unset_env` (by default
  `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`). A missing CLI is
  `binary:pi` / `binary:claude` in `cof check` and `cof doctor`; an auth or
  version error carries the CLI's own message. Configure `binary`,
  `default_model`, `thinking` (pi), `timeout_seconds`, `unset_env` and
  `extra_args` under `runtime.adapters.pi` / `runtime.adapters.claude_code`.
  See the [Orchestration Reference](docs/orchestration-reference.md#coding-agent-cli-adapters-pi-and-claude_code).
- **`agent` tool plugin: a delegated pi or Claude Code session as a tool effect.** `provider: agent` runs one headless coding-agent session with its own tools on, in `cwd`, through the CLI's own login (`engine: pi | claude_code`, default from `runtime.plugins.agent.engine`). The multi-line prompt goes in a temporary file (pi) or on stdin (Claude Code), never in argv; `model`, `thinking` (pi), `permission_mode` and `trust_project_settings` (Claude Code), `tools`/`exclude_tools`, `session` (resume an id), `extra_args`, `env` and `unset_env` shape the call. For Claude Code, `tools` is an allowlist of built-in tools: with `tools` set and no `permission_mode`, the session runs under `dontAsk`, so a call outside the list is denied, and `exclude_tools` is a hard deny in every mode. By default a Claude Code session ignores the repository's own settings (hooks, the API key helper, project MCP servers) and gets the repository root's `CLAUDE.md` appended to its prompt; `trust_project_settings: true` opts out. With `result_file` (+ optional `result_schema`) the agent must write a JSON file: a missing or invalid one gets one repair turn in the same session quoting the errors, and `value` is the parsed JSON; otherwise `value` is the final reply. `meta.raw` records `session_id`, `turns`, `tool_calls`, `tokens`, `cost` (when reported), the path of a compact transcript log and, for Claude Code, `permission_mode`, `project_settings` and `project_instructions`. The session runs in its own process group, so `timeout_ms` or a cancelled run stops everything the agent started. The agent runs with the user's permissions and is not sandboxed; it is tagged `shell`, `fs-write` and `network` for capability consent. See `docs/plugins/agent.md`.
- **`service` tool plugin: start, own and stop long-running background
  processes** (#368). `action: start` runs a command in its own process
  group with its output in a log file, refuses a port held by a process it
  did not start (reporting that process's pid, command and working
  directory, and never signalling it), and waits until an `http(s)` URL
  (certificate checks off, for local dev certificates) or a TCP port is
  ready — failing with the tail of the log if the process exits first.
  Ownership records (process group, leader start time, boot time, ports,
  log) are written under a file lock in `runtime.plugins.service.state_dir`
  (default `~/.config/circuitry/services`); a stale record is dropped, and
  a pid now belonging to another process is never signalled. `action: stop`
  sends SIGTERM to the group, then SIGKILL to whatever is left after a grace
  period, waits for the ports to be free, and is idempotent; `action:
  status` reports running, ready and the port holders. Put `action: stop`
  in a `finally:` block to stop a service when the run ends. Needs the
  `shell` and `network` capabilities.
- **`agents/agent_loop`: an orchestration that is itself a tool-using agent
  (#369).** A `while` loop reads a transcript file, asks the model for one
  `prompt_type: json` decision (`{thought, tool, args, done, answer}`),
  dispatches it to one read-only tool inside `workdir` (list a directory, read
  a file, ripgrep, git status/log/diff/show), and appends the step to the
  transcript. It stops on `done` or after `max_steps`. An unknown tool or a
  path outside `workdir` is reported back to the model, not run. The document
  names no adapter or model. The transcript goes to a
  randomly named `$TMPDIR/circuitry-agent-loop-<uuid>.md` by default, never
  into `workdir`.
  [The agent loop](docs/agent-loop.md) explains a pass, the limits (cost per
  step, no memory beyond the transcript, the allowlists as the boundary) and
  how to add write tools.
- **A host pin for the `service` tool.** `runtime.plugins.service.allowed_commands` bounds which commands `service`'s `start` may run, matched the same way as the `shell` plugin's own pin: an argv command's `command[0]` must be a bare name in the pin, and `shell: true` is refused unless the pin names `sh` (which then admits any string — the pin is all or nothing in shell mode). The refusal happens before anything starts: no state directory, no port claim, no process. It is a ceiling even for a trusted document's own `runtime.plugins.service.allowed_commands` (the shell pin's own rule, now shared by `service`'s pin too), and a limited document's `runtime:` block cannot set it at all. Without a pin, `service` behaves exactly as before. Ported to `electricity` with the same denial text.
- **`cof doctor` gives the `scripted` adapter a reason line.** When its
  replies file is found and valid, the "Missing / message" column now names
  it with its counts (`"<path>: <n> replies across <m> paths"`) instead of
  "—".
- **The `agent` tool's `transcript` param.** An optional file path (relative to
  `cwd`, or absolute) where the compact transcript is written instead of a
  temporary directory nothing removed — the parent directory is created, and
  the file is appended to across the session's turns, including the repair
  turn. `meta.raw.transcript` points at it once a turn has written to it (`null`
  before then). Without the param, behaviour is unchanged.
- **A `namespace` param for the `service` tool.** `start`, `stop` and `status` take an optional `namespace` (the same character rule as `name`), keying the record by `<namespace>@<name>` instead of bare `name`. Two orchestrations using the same service name in different namespaces keep separate records and processes: one's `stop` never reaches the other's, and `status` in one namespace never sees the other's record. Ports stay a machine-wide resource — a port held by another namespace's service is still refused at `start`, naming that namespace and name. Without `namespace`, a record (and its default log path) is byte for byte what it was before this field existed. Ported to `electricity` with the same record layout, so a namespaced service one engine starts, the other can find and stop.
- **Prompt composition.** A new `type: yield` effect renders a template and stores the text with no model call. A top-level `prompts:` map declares named prompts (text or `{file: <path>}`), and `{{> name}}` splices a declared prompt's own text (rendered in place, in whatever template includes it) or a `yield`/text-`prompt` effect's resolved value (inserted verbatim, never re-rendered, so a model's reply cannot inject tags) into a prompt template or messages, a declared prompt, a prompt file, a tool's `params`/`prompt`/`params_json`, or a `use` effect's `inputs`/`inline`, with one trailing line break dropped. `cof check` rejects an unknown name, a name that is both declared and an effect, an effect that is neither `yield` nor a text `prompt`, and a cycle among declared prompts. A prompt file is confined to the document's project (a library document resolves against its own location the same way, except a `github` source, confined to the cached tree at its pinned commit), with symlinks resolved before the check.
- **`cof check` warns about a `{{> name}}` reference that cannot be guaranteed to have run yet, because it crosses a `flow: tree` dynamic or `reflector`.** A sibling inside the same `flow: tree` dynamic/`reflector` (or the document's own top-level `flow: tree`), or anything nested under one of that container's children — including inside a loop's body, since a loop's own `flow` never affects the order of steps within one pass — dispatches with no fixed order, so the reference can render `""` at run time even though the name is real. The warning resolves a bare reference with the same scope rules `cof check`'s own name resolution already uses: a named dynamic's/reflector's own children are never bare-visible, even to each other; only the dotted form reaches them. It never changes `ok` or the exit code, and does not fire for `flow: chain`, where order is defined, or for an enclosing container that has already finished before the `flow: tree` container even starts. Ported to electricity's `check_report` with the same text. (#405)
- **`cof check` now also warns on a `{{> <loop>.<step>}}` reference to a loop-body step, a fixed pass, or `last`.** These resolve through the exact same loop state a direct `prime.<loop>.<step>` reference does, and fail the exact same silent way — the existing loop-reference warning now flags both forms. Ported to electricity's `check_report`. (#405)
- **The `agent` tool's usage counts in the run totals.** `ToolResult` gained
  optional `tokens_sent`, `tokens_received` and `cost_usd` fields; `ToolRuntime`
  copies a value that isn't `None` into `meta.tokens_sent`, `meta.tokens_received`
  and `meta.cost_usd` — the same fields a `prompt` effect sets — summing a
  retried tool's attempts into `tokens_sent_total`/`tokens_received_total` the
  same way a retried prompt's do. The `agent` plugin fills them with the
  session's totals over every turn, including a repair turn; `meta.raw.tokens`/
  `meta.raw.cost` are unchanged. `runtime.last_run.totals` and the `dynamic`
  tree's live token sums now include an `agent` effect's usage — in a chain, a
  loop, or a `use` child — with no special case. Every other tool provider is
  unaffected: `None` means no new meta keys appear.
- **`cof run --events <file>` / `cof run-library --events <file>`.** Writes a
  JSONL stream of effect starts and ends as the run goes — one line per
  `run_start`, `dispatch`, `start`, `end` and `run_end` event, written and
  flushed the instant it happens. Shows what `--live-state` cannot: a running
  tree branch or `use` child (invisible there until it finishes) and a
  running chain leaf (visible there only if a coalesced write happens to
  land while it runs). See the orchestration reference's "Watching a Run"
  section for the format. (#419)
- **`electricity/` — a preview Rust runner for Circuitry orchestrations.** A Cargo workspace (`electricity/Cargo.toml`) alongside the Python package, sharing its version (`[workspace.package] version` kept equal to `pyproject.toml`'s, checked by a test and the release workflow). The `electricity` binary compiles a document and `config.json` and runs it end to end for the content this preview supports, aiming at the same final state, `--live-state` and `--events` output as `cof run`, and refuses what it doesn't support yet with a message naming the refused content and pointing to `cof run` — see `electricity/README.md`'s preview section for exactly what runs and what's refused today, and `electricity/DESIGN.md` for the design. Its CLI recognizes every flag (`-e`, `--out`, `--pretty`, `--live-state`, `--events`, `--profile`) in any position and rejects an unknown one as a usage error (exit 2); the `runtime:` block it merges against `config.json` is the same ceiling-aware deep merge `cof check` uses, rejecting a malformed `runtime.complexity`/`runtime.persistence` block with Circuitry's own message. From this repository's next tagged release on, the release workflow attaches static Linux (x86_64, aarch64) and macOS (aarch64) archives and a multi-arch container image (`ghcr.io/kenankstipek/electricity`) to the GitHub release, marked as a preview.
- **`oscilloscope/` — `osi`, a preview terminal UI that watches and launches a Circuitry orchestration run.** A Cargo workspace (`oscilloscope/Cargo.toml`) alongside `electricity/`, sharing its version the same way. `osi <orchestration> [config.json]` launches a run (on `cof`, or on the electricity preview with `--engine electricity`) and `osi watch <dir | state.live.json>` attaches to one already running; both show a plain-text log, or on a TTY an interactive terminal UI (header, plan tree, log pane), ending on the run's own final status and the engine's exit code. The first Ctrl-C/SIGTERM/SIGHUP cancels gracefully, a second forces it, and `osi` never leaves the engine running after it exits cleanly — see `oscilloscope/README.md` and `oscilloscope/DESIGN.md`. From this repository's next tagged release on, osi's own preview archives are attached to the GitHub release alongside electricity's.
- **`github` library source + `cof library refresh`.** A library source can now be a GitHub repository subtree — `{"type": "github", "repo": "owner/name", "ref": "main", "path": "library/", "name": "hub", "token_env": "GITHUB_TOKEN"}` — which makes publish-by-PR to a library repository a first-class consumption path (see [`docs/shared-library.md`](docs/shared-library.md)). Entries are served from a **SHA-pinned cache** at `~/.cache/circuitry/library/<source>/<sha>/` (honours `XDG_CACHE_HOME`; overridable via `CIRCUITRY_CACHE_DIR` or the source's `cache_dir`), read exactly like a folder source. **Only `cof library refresh [<source>]` touches the network** — `cof list / info / run / eject` never fetch implicitly, so they work offline and an unfetched source is an empty source with a "run `cof library refresh`" notice rather than an error. Refresh resolves `ref` → commit SHA via the REST contents API (stdlib `urllib`, no new dependency), re-downloads only when the SHA moved (`unchanged` otherwise), stages the new tree beside the old one, and prunes superseded SHAs. Auth is by environment variable **name**: `Authorization: Bearer $<token_env>` when set, unauthenticated for public repos; the config, the cache index, and serialised state hold only the variable name. 401 / 404 / rate-limit responses are reported with the corrective action attached. See [`docs/library-sources.md`](docs/library-sources.md#github).
- **Cross-source `use ref:` with recorded commit pins.** A `use` effect's `ref:` now resolves through the same `LibraryRegistry` as the CLI instead of the curation library alone, so orchestrations compose across sources: **bare** refs (`utilities/critique`) search `runtime.library.sources` in precedence order, **source-qualified** refs (`hub:utilities/critique`) resolve in exactly that source and never fall through. Every resolution against a SHA-pinned `github` source records a **pin** — source, ref, commit SHA, and cache path — into the run state at `runtime.library_refs` (and onto the effect's own `meta.library_ref`), so a later run reproduces the identical tree **offline from cache**; local sources record the resolved path with a null SHA. A ref whose source has never been refreshed now fails at **validate / preflight** time, before any effect runs, with the exact `cof library refresh <source>` command in the message — including refs reached transitively through other orchestrations. Static cycle detection (`cof check`, the TUI Diagnostics view) traverses cross-source refs through their cache paths, so a cycle that closes through a remote source is caught statically. See [`docs/orchestration-reference.md`](docs/orchestration-reference.md#use) and [`docs/library-sources.md`](docs/library-sources.md#referring-to-entries).
- TUI library browser now reads every configured library source (`runtime.library.sources`) rather than only the bundled curation library: per-entry source badges, an `s` source filter, `r` to refresh fetchable sources on a worker thread (the view stays usable, and a failed fetch keeps the cached entries under a stale banner), source provenance in the detail pane (repo / ref / pinned SHA / fetched-at for a github source), `enter` to run and `e` to eject uniformly from any source, and source-qualified names wherever two sources claim the same one. An un-fetched github source renders a "press r to fetch" state instead of an empty box.
- **Changelog fragments — `changelog.d/`.** Every change now ships its changelog entry as a new file, `changelog.d/<issue-or-pr>.<type>.md`, instead of appending to `CHANGELOG.md`'s `## [Unreleased]` section. Because each PR writes a distinct path, parallel PRs no longer conflict on the shared changelog hunk. `python scripts/build-changelog.py` compiles the fragments into the Unreleased section at release time (deterministic order: section, then filename) and deletes them; `--dry-run` and `--check` inspect without writing. `python scripts/check-changelog.py` is the CI gate: code changes must add a fragment and must not edit the Unreleased section, with a `no-changelog` label / `[skip-changelog]` title escape hatch. See [`changelog.d/README.md`](changelog.d/README.md).
- **`timeout_ms` can be read from state: `timeout_ms: {from: <path>, default: <int>}` on `tool` and `prompt` effects.** The value is resolved each time an attempt is dispatched, from current state, loop bindings included, so a step's budget can be decided at run time (by an earlier step, or by a `use` child's inputs) instead of being repeated as a literal on every effect. It must resolve to a positive integer: anything else, or a missing path with no `default`, fails the effect with an error naming the path. `default` applies when the path is missing. Rounding, adapter caps and retries behave as for a literal. `cof check` validates the form (a rooted path string, a positive integer default).
- `shell` and the subprocess-based tool plugins (`git`, `gh`, `ripgrep`, `docker`, `pytest`, ... — every one built on the shared subprocess base) accept an optional `parse: json` param: `value` is then the parsed JSON of stdout (object, array or scalar) instead of the text, with the raw stdout still on `meta.stdout`. Empty or invalid stdout fails the effect with the exit code and the beginning of stdout; with `allow_nonzero: true` a nonzero exit's stdout is parsed the same way and `meta.exit_code` stays visible. Works on both engines (#565).
- **`{from: <path>, as: json}` references.** Add `as: json` to a `{from: <path>}` reference — anywhere inside a tool effect's `params` (any depth, list items included) or in a `use` effect's `inputs` — and the param receives the value at that path as compact JSON text (keys in their stored order) instead of the native value, so an object or array can reach a string-only param such as a `shell` `args` entry without a separate `json` effect in `stringify` mode. A `default:` on the reference is applied before serialization. A value JSON can't carry (`NaN`, bytes, ...) fails the effect with an error naming the param's path, and `cof check` rejects any `as` value other than `json`. Without `as`, behaviour is unchanged. The `electricity` runner implements the same modifier.
- **`--resume` continues inside a `use` child.** With `runtime.state.record_children: true`,
  `cof run --resume` no longer reruns an unfinished `use` child from its first effect: the
  child's finished effects are reused and it continues at its first unfinished one, with the
  same rules for chains and loops as the top level, at any depth of nested `use`. It does so
  only when the child's document (`meta.orchestration_sha256`) and resolved inputs
  (`meta.inputs`) match the saved record, and its own `expect:` did not judge the output false;
  otherwise the child runs from its start, as before.
  A child interrupted by Ctrl-C, SIGTERM or SIGHUP now keeps its record too. Without
  `record_children`, nothing changes.
- **`--resume` continues inside an unfinished loop pass and `if` branch.** `cof run --resume`
  no longer reruns a named chain loop's unfinished pass from its first body effect: the pass the
  saved run stopped in reuses its body effects that finished without error and continues at the
  first one that didn't, by the same rule as at the top level. A `while` loop runs that pass
  without evaluating its condition again. An unfinished named `if` evaluates its condition again
  as before; when the condition selects the branch it took last time, that branch continues at
  its first unfinished effect, and when it selects the other branch, that branch runs from its
  start. A nested loop, `if`, `dynamic` or `use` that is the first unfinished effect of such a pass
  or branch resumes inside itself too, so with `runtime.state.record_children: true` a `use`
  continues inside its child at any depth. Tree-flow loops, unnamed loops and `if`s, `reflector`,
  and a pass with no saved record run from their start, as before. electricity has no
  `--resume` yet, so this applies to `cof` only.
- **`runtime.state.prompt_sent` keeps prompt text out of saved state.** A `prompt` effect records the text it sent in `meta.prompt_sent`, whole, however large; a document that sends many big prompts makes `--out`, `--live-state`, `--resume` and persistence carry every one. `runtime.state.prompt_sent` (config, or the document's own `runtime:` block) takes `full` (the default, as before), `sha256` (`meta.prompt_sent` is `null`) or `head:<N>` (the first N characters, then `\n[… <M> more characters not recorded]`). In every mode two new fields describe the whole text: `meta.prompt_sent_sha256` (hex SHA-256 of its UTF-8 bytes) and `meta.prompt_chars` (its length in characters). Only the record changes: the adapter, retries, fallback, complexity scoring and token estimates still see the whole text. `cof check` rejects any other value, and `head:0`, naming the key. `electricity` records the same fields.
- **A prompt's text can be read at dispatch from a file named in state.** A `prompt` effect's `template`, and a message's `content`, accept `file: {from: <state path>}` with a required `within:` directory (a literal absolute path, or `{from: input.<name>}`): the state value is the file's path, resolved against `within`, which the file must stay inside after symlinks are resolved. The file is read once per execution of the effect, before the first attempt, and sent verbatim, never rendered, so a text that contains `{{` survives; the cap is 1 MiB, as for `{file: <path>}`. Each failure (no such file, not a regular file, outside `within`, unreadable, not UTF-8, too large, a state value that is not a string) fails the effect under `on_error`, naming the effect, the field and the path. `meta.template_files` lists one `{field, path, sha256, chars}` per file read, and the file's content is run data, not part of the document hash `--resume` checks. A limited document (a library entry, MCP, REST, a generated plan) can name a literal `within` only inside its project, a document run by path any directory, and a document generated at run time cannot use the form. A `use` child named by `path:` has its parent's trust, and a child resolved through the library is always limited. A reflector's plan prompt cannot use the form (a compile error). Combined with `runtime.state.prompt_sent: sha256`, a prompt built in a file leaves no copy of its text in state. `electricity` supports the same form.
- The `claude_code` and `pi` adapters have aliases: a `runtime.adapters.<alias>` entry with `adapter: claude_code|pi` runs that CLI with its own settings and an `env` map set in the CLI child's environment (also accepted on `runtime.adapters.claude_code` and `pi`). `provider: <alias>` and `<alias>:<model>` select it, `meta.adapter` records the alias name, `env` values never reach saved state, and the trust boundary is unchanged.
- **`systemone` tool plugin: typed decisions about a piece of state.** `provider: systemone` calls `POST /v1/systemone` (TypeSafe's hosted API and the local servers that copy it) with `model`, `questions` (`noul`, `choice`, `score`) and a `state` or a `state_file`, and returns the `answers` map as `value`. Every answer is checked against its question before it reaches the document (a missing answer, a type mismatch, an undefined option, probabilities that are not finite, not in [0, 1] or do not sum to 1, a `noul` or `score` out of range); each failure names the question id. The server is a host setting under `runtime.plugins.systemone` (`base_url`, `api_key_env`, `allow_remote`): a limited document cannot change it, only a loopback host is accepted unless `allow_remote` is `true`, and the key is read from the named environment variable and sent only as a bearer token to `base_url`. A redirect is never followed. `state_file` is read at dispatch and must lie inside a required `within` once symlinks are resolved (a limited document's `within` must lie inside its own project), so a long state stays out of saved state; `meta.raw` records `state_sha256` and `state_bytes` instead. 408, 429, 529 and 5xx are retried, honouring `Retry-After`; 400, 401, 413, 415 and 422 are not, and `meta.raw.error_kind` names them. `cof check` rejects a missing `model`, both or neither of `state` and `state_file`, an unknown question type and badly shaped `criteria`. electricity refuses the plugin like the other cof-only plugins. A document with no file of its own (a `use: inline` child, a reflector or decomposition plan, stdin, an SDK string) cannot use `state_file` or name a `within`: a compile error like `{file: …}`'s. An unquoted YAML `true`, `no` or `1` key in `criteria` is checked and sent as the string JSON writes for it. The key is scrubbed from everything the server sends back. See `docs/plugins/systemone.md`.
- **`resume: restart` on `dynamic` and `use`.** Under `cof run --resume`, a
  scope with `resume: restart` that did not finish runs from its first
  effect in a fresh state, with its `finally:` as usual, instead of
  reusing its finished effects; a `use` runs its child from its start even
  when its saved record (`record_children`) matches. A scope that finished
  is still skipped, and it holds at any depth (a resumed loop pass, an `if`
  branch, a `use` child). For scopes whose first effects acquire something
  their `finally:` releases (a server, a lock), which a stopped run has
  already released. `resume: continue` is the default and today's
  behaviour. `cof check` rejects the key on any other effect type and any
  other value; electricity validates it the same way. See [Resuming a
  Run](docs/orchestration-reference.md#resume-restart).
- **The `agent` tool reads its prompt from a file named in state.** A `tool`
  effect with `provider: agent` accepts `params.prompt: {file: {from: <state
  path>}, within: <dir>}`, the form a `prompt` effect's `template` takes, by
  the same rules: the file is read once per execution, before the first
  attempt (a retry and the repair turn use that text), and sent verbatim to
  the pi or Claude Code session; `within` is required (a literal absolute path
  or `{from: input.<name>}`), the file must stay inside it once symlinks are
  resolved, and a limited document's `within` stays inside its own project.
  No such file, not a regular file, outside `within`, unreadable, not UTF-8 or
  larger than 1 MiB fails the effect under `on_error`, naming the effect,
  `params.prompt` and the path. `meta.template_files` records `{field: "params.prompt",
  path, sha256, chars}` and `meta.params_rendered.prompt` keeps the `{file,
  within}` form, so the text appears nowhere in `--out`, `--live-state` or
  persistence. `params_json` cannot supply the form, and with `params.prompt`
  in the form it must not set `prompt` (its other params still may): `cof
  check` rejects both when the raw `params_json` shows them, and the effect
  fails at dispatch otherwise. A string `prompt` is unchanged. electricity
  compiles the same checks; it does not run the `agent` tool. See
  [A prompt from a file](docs/plugins/agent.md#a-prompt-from-a-file).
- **`runtime.state.parsed_stdout: drop` keeps a parsed step's raw stdout out
  of saved state.** With `parse: json`, a `shell`, `git`, `gh` (or other
  subprocess-family) step records its stdout twice: parsed on `value` and raw
  on `meta.stdout`. Under `drop`, a step whose stdout parsed records
  `meta.stdout: null` plus `meta.stdout_chars` (its length in characters) and
  `meta.stdout_sha256`; `value` is unchanged. `full` is the default and
  today's behaviour. A failed parse already records no stdout, so `drop`
  leaves failures unchanged, and a step without `parse: json` keeps its
  stdout. Like `prompt_sent`, the key sits under `runtime.state` (config, or
  the document's own `runtime:` block); `cof check` rejects any other value,
  naming the key. `--resume` works on a state written with `drop`.
  electricity records the same fields. See [Recording parsed
  stdout](docs/orchestration-reference.md#recording-parsed-stdout-runtimestateparsed_stdout).
- **`CIRCUITRY_SYSTEMONE_URL`.** Sets the `systemone` tool's
  `runtime.plugins.systemone.base_url` over the config layer (with `--config`
  too), as `CIRCUITRY_COMFYUI_URL` does for ComfyUI, so a host can point one
  run at its own server without copying the user's config. The other
  `systemone` settings stay in config: the value is checked like `base_url`,
  and a non-loopback URL from it is still refused unless config says
  `allow_remote: true`. `cof` only. See
  [systemone](docs/plugins/systemone.md#host-settings).
- **`cel` tool: a step that computes a value with CEL.** `provider: cel` evaluates `params.expr` against the bindings an `if` at the same position sees (`state.input`, `state.prime`, `state.runtime`, and an enclosing loop's `each.as` and `iter`) and writes the result as JSON: lists, maps (in their key order), strings, numbers, booleans and `null`, with timestamps and durations as ISO 8601 strings. An unset `state.` path gives `null` and a warning, as in `if`, and `strict: true` fails the effect instead; an optional `schema` must match the result. `cof check` parses the expression and checks the names it reads, so the params are literal: never Mustache-rendered, no `{from: ...}`, no `params_json`. It needs no capability and does no I/O.
- **Secrets for `http` headers and subprocess tools' host `env`, kept out of every record.** Host config `runtime.secrets.<name>` defines a secret as `{keychain: {service, account?}}` (the macOS Keychain, through `security find-generic-password -w`), `{command: [argv...]}` (its stdout, trimmed) or `{env: NAME}`. A document names one as `{secret: <name>}`, with an optional literal `prefix` such as `"Bearer "`, only as a value in an `http` effect's `params.headers` or in a subprocess tool's `runtime.plugins.<name>.env`; it is resolved when the effect dispatches and never appears in `params`, `meta.params_rendered` (which shows `Bearer [secret:<name>]`), `meta.raw`, errors, events or logs, and a response, process output or error that echoes it has it replaced with `[secret:<name>]`. A secret that cannot be resolved fails the effect with an error naming it, never its command's output. Only a document run by path may name one: a limited document, library entry or generated plan that does fails before anything runs, and one written anywhere else, or reaching a header through `params_json` or `{from: ...}`, is refused. `cof check` lists the secrets a document names. `http` gets `redirects: follow | never | strip_auth`: `never` fails on any 3xx, and `strip_auth` follows only to `https`, without `Authorization` or a secret's header to another origin; the default is `strip_auth` when a header came from a secret and `follow` otherwise. electricity implements `redirects` and refuses a document or run that names a secret, with the preview message.
- **Secrets defined in a document run by path.** A trusted document may define `runtime.secrets.<name>` in its own `runtime:` block (a definition says where to read a secret, never the secret itself), so a project's orchestrations run on a new checkout without editing config.json. Its entries are added to the host's by name instead of replacing the host's whole `runtime.secrets` block, and one with a host secret's name replaces that definition for the run; "Applied host settings" names each as `runtime.secrets.<name>`, never its definition. A `use: path:` child resolves the root document's definitions, and a limited document's `runtime.secrets` is still ignored. `cof check` lists each secret with where it is defined: `host`, `document` or `not defined` (`--json`: `secret_sources`).
- **`http` saves a binary response body to a file: `save_to`.** A 2xx body is written to the named file as raw bytes, never decoded and never kept in state; `value` is `{path, bytes, sha256, content_type, status}` and `meta.raw` has no `body`. The path is relative to the working directory, or to a `within:` directory (literal, or `{from: input.<name>}`), and must stay inside it once symlinks are resolved; missing directories are created. A path outside it, a symlink or directory target, or an existing file without `overwrite: true` fails the effect before any request. `max_bytes` (100 MiB by default) caps the body, and the body goes to a temporary file that is moved into place only once complete, so a failure leaves no partial file. A non-2xx response writes nothing (with `fail_on_error: false`, `value` has a null `path`). It works with `redirects` and secret headers unchanged; `parse` other than `auto` is a `cof check` error. Only a document run by path may name `save_to` or `within`. electricity refuses a document that uses it, with the preview message.
- **A `report` effect.** Renders a message, plus optional `data` selected from
  the shadow state, and publishes it to every watcher — `cof run`'s own
  console (one line, `▸ <message>`, on a real TTY only, suppressed under
  `--quiet`/`--json`/`--tail`), the `--events` stream (a new `report` line)
  and the state graph, when named. A report never fails the run (no
  retries, no `on_error`, no capability check) and is never counted as
  work: it never fires a start/end event and never counts toward
  `runtime.last_run.totals.effects_run`. It can go anywhere any other
  effect can — the top level, `dynamic`, `if` branches, loop bodies, `use`
  children and `finally`. electricity implements the same behaviour, byte
  for byte on `--events` and in state. `cof tui`'s plan view recognizes the
  new effect type and `oscilloscope` compiles against it without treating
  it as a plan row; the osi display itself (status line, log, details
  pane) is a follow-up (#610).
- **`cof check` on a root lists the secrets its `use: path:` children name.** Recursively, as far as the compiler resolves them: a `path:` child inherits its parent's trust, so its own `{secret: ...}` resolves from the root's own `runtime.secrets` exactly as an actual run would, confined to the same project boundary the run gives it, and the root's check now shows it that way, naming the child, apart from the secrets list with a semicolon rather than its comma, printed relative to the root's own folder when it is inside it (`Secrets: billing (host), github (document; named by child.yml)`; `--json` adds `secret_children`, the resolved path of every child naming each secret, by name). A secret both the root and a child name is listed once, with `root` and the child both in `secret_children`. A `use: ref:` child, and the deprecated `orchestration:` field once it falls back to the library, are always limited, so neither is ever walked this way, and one that names a secret is still refused when it actually runs, unchanged. Checking a document on its own keeps today's view, with a one-line hint that a parent running it as a `use: path:` child may still define a secret it shows as not defined.
- **Reports reach runtime plugins and `cof tui`.** A `report` effect now
  fires an optional `on_report` hook on every loaded runtime plugin —
  `report`, a dict with the same fields as the `--events` report line minus
  its envelope: `ts`, `path`, `level`, `message`, then `data` or
  `data_truncated` past the 16 KiB compact-JSON limit. A plugin missing the
  hook keeps working unchanged, and a plugin that raises is logged without
  failing the run, the same contract `on_effect_start` already has. Reports
  reach plugins whether or not `--events` is set, from every entry point
  that loads runtime plugins (`cof run`, MCP, the SDK, `cof tui`, the
  scheduler and REST trigger). The built-in plugins that forward
  `on_effect_complete` forward reports too: `jsonl-file` and the pub/sub
  publishers (`kafka`/`rabbitmq`/`nats`) get a `report` event; OpenTelemetry
  and Honeycomb add a `report` span event on the run's own span; Sentry adds
  a breadcrumb; Datadog and Prometheus add a `level`-tagged counter
  (`circuitry.reports` / `circuitry_reports_total`); Loki and CloudWatch add
  a labelled log line. ClickHouse, SurrealDB and the six
  `SqlPersistenceBase` plugins (`postgres`/`mysql`/`mssql`/`cockroachdb`/
  `duckdb`/`sqlite`) don't implement the hook: they record runs and
  effects, and a report is not an effect, so none of them gain a row for
  it (pair one with a forwarding plugin such as `jsonl-file` to keep
  reports too). The document/KV/object snapshot stores don't need the
  hook either — a named report is already in the whole-state snapshot
  they persist. `cof tui`'s Run view now shows each report in
  a run log, `▸ <message>` (the message's first line, capped at 120
  characters, warnings in the theme's warning colour), and tracks the
  latest one on the status line.
- **`meta.tokens_cached_in`/`meta.tokens_cache_write`.** A prompt effect, the
  `agent` tool, and any other adapter call recorded on a node now carry how
  much of the input the provider served from its own cache (`tokens_cached_in`)
  and wrote to it (`tokens_cache_write`), right after `meta.tokens_received`,
  on both engines. Each is set only when the provider's reply carried that
  count, even when it is 0 — absent, never `null`, otherwise. The two sum
  across retries, fallbacks, decomposition and split parts, and `use`
  children the same way `tokens_sent_total`/`tokens_received_total` already
  do, and `runtime.last_run.totals` gains the same two keys, present only
  when at least one effect reported one.
- **`--events` gets a `decision` line.** Right after an `if` or `while`
  condition evaluates, both engines write one `decision` line: `path`, `kind`
  (`if`/`while`), `mode` (`cel`/`model`), the outcome (`branch` for an `if`;
  `continue`/`iteration` for a `while`), the CEL `values` a condition read
  (`unset` alongside, and `values_truncated` past 16 KiB, the same rule
  `report` data already follows), or a model condition's `answer`, and
  `error` when the condition raised.
- **The `agent` tool publishes a live summary while a session runs.** The CLI's own output is now read as it arrives, through a reader thread `core.cancellation.run_tracked` hands each line to, rather than only after the whole call finishes. While running, the effect's node gains `meta.live` — numbers, times, ids, the model name and tool names only, never prompt/reply/thinking text, tool arguments, tool output, file contents, the environment or error text — published through `Store.set` at most once a second, so `--live-state` shows a multi-minute session's turns, tool calls, the tool currently running, token and cache usage so far, context size and diff stats instead of a blank bar. A retried attempt gets a fresh one carrying `earlier_attempts` from before it; the repair turn continues the same one; it is removed once the attempt ends, except when the run itself is interrupted, when it is left as the only record of that attempt's session id and transcript. `meta.raw` gains `context_tokens`, `context_window`, `tool_counts`, `turn_tokens`, `files_changed`, `lines_added` and `lines_removed` once the attempt ends.
- **Aliases of any adapter.** A `runtime.adapters.<alias>` entry with `adapter: <name>` now works for every built-in adapter except `host_claude` (before: `claude_code` and `pi` only), e.g. several OpenAI-compatible endpoints in one config, each with its own `base_url`, `default_model` and `timeout_seconds`. An alias uses its target's credential.
- **A retried `use` keeps every attempt.** When a `use` ran more than once, `meta.attempts` lists each attempt, oldest first: its `value`, `error`, `expect` result, `child_errors` and start and end times, plus its child's effects (`children`) when `runtime.state.record_children` is on. The proposals an `expect` turned down are now in the run's state, and while the `use` retries, its own `expect` and `inputs` can read the attempts before the current one (#659).
- A failed prompt records `meta.http_status` (the failed response's HTTP status) and
  `meta.error_code` (the provider's `error.code`, else `error.type`), from the attempt
  that produced the final error; each failed `meta.fallback_attempts[]` entry carries
  its own. Absent when unknown. The scripted adapter's error replies take a `code`.
  `meta.error`'s `All adapter attempts failed: [...]` text now shows each attempt's
  `error_code`/`http_status` too.
- **A retried `prompt` or `tool` keeps every attempt.** `meta.attempts`, already recorded for a retried `use` (#663), now covers `prompt` and `tool` effects too: when a pass ran more than once, it lists each attempt, oldest first, with the deciding (last) attempt's own fields repeated at the top level. A tool's entry adds `expect`, `exit_code` and `status_code` (each only when the provider sets it); a prompt's adds that attempt's own `fallback_attempts`, `tokens_sent` and `tokens_received`. The replies and exit codes an earlier attempt produced before a retry started are now in the run's state, written before the backoff wait so `--live-state` and a retried tool's own params can read them too (#668).
- **Per-adapter `api_key_env`.** Any keyed adapter's own `runtime.adapters.<name>` block — built-in or an alias's — now accepts `api_key_env`, naming the environment variable to read its credential from in place of the provider's own default: two accounts of the same provider, or a gateway with its own token, can now live in one config. A keyless OpenAI-compatible adapter (`lmstudio`, `vllm`, `llamacpp`, ...) sends `Authorization: Bearer <value>` once it is set. An invalid name is a config error, reported up front the same way a broken alias is. Honoured only from config — an orchestration document's own `api_key_env` is ignored with a warning, regardless of `enabled_adapters`.
- `cof run` and `cof run-library` accept `--adapter <name>` and `--model <name>`, overriding the adapter/model for a single invocation. Flags sit at the top of the precedence chain (above `--profile`, the orchestration, `CIRCUITRY_ADAPTER`/`CIRCUITRY_MODEL`, and config files) and are recorded in `runtime.effective_settings.sources` as `cli`. `cof run --last` replays them.
- **Size trigger for decomposition.** A second, independent trigger alongside
  the existing complexity-score one: when a prompt effect's rendered input
  strictly exceeds a token budget (`runtime.complexity.splitting`, or the
  effect's own `split.budget_tokens`), the runtime slices its one largest
  state reference deterministically — a list into whole items, a mapping
  into whole entries, text at its own structure — generates a `loop`+`prompt`
  plan (no planner call), runs the parts in parallel, and merges the results
  back at the effect's own path: natively for `text`/array output, through an
  author-supplied `split.merge.template` reduce prompt otherwise. Size is
  checked before the score trigger at the same dispatch seam, and shares its
  record: `meta.decomposition` gains `trigger: "score"|"size"`. `--split/
  --no-split` on `cof run` and the TUI's launch form mirror `--decompose`.
  `cof check` warns when splitting is enabled and a prompt's output type
  needs `split.merge.template` but has none. electricity parses
  `runtime.complexity.splitting` with the same validation, but refuses to run
  a document that enables it or a prompt that sets `split.budget_tokens`,
  with the standard preview marker. See
  [Complexity Configuration → `splitting`](docs/complexity-config.md#splitting).
- **Live token accounting for prompt effects.** Ollama, the OpenAI-compatible
  adapter family, `openai` and `anthropic` now stream their replies by
  default (`runtime.adapters.<name>.stream: false` restores the old
  non-streamed request); a running prompt effect publishes `meta.live`
  (tokens sent/received, an estimate while they're still arriving, chars
  received, tokens/sec) the same way the `agent` tool already does, removed
  once the attempt ends. `--events` carries a new `progress` line for a
  streamed prompt's own throttled updates. The `scripted` adapter can
  deliver a reply as a list of `chunks` for deterministic testing of the
  same mechanism.
- **osi: a running prompt's live token figures on the Tape.** The Tape's
  running row reads its own elapsed time and, on a retry, its own attempt
  number first (the row's own column is cut from the right the moment the
  pane is too narrow for all of it): `0.6s · ↓≈41 t · 68 t/s` while a
  streaming adapter answers (the received count marked `≈` until the
  provider reports an exact one, the rate once there's been enough of a
  second delta to measure one), `1.2s · waiting for the first token`
  before the first delta, `1.0s · attempt 2 · waiting for the first
  token` once a retry is under way; a non-streaming adapter keeps only the
  elapsed time and attempt. The token bar and the Totals row draw this
  running estimate in the faint style and add it to the exact total,
  settling to the normal style the instant the prompt finishes, with no
  double counting. The detail pane's own Live block shows First Token,
  Received, Sent and Attempt for a running prompt (`no live figures from
  this adapter` for a non-streaming one). `osi watch` on `--events` alone
  drives the same figures from the latest `progress` line, with no live
  state to read at all -- paired with a plan (`--plan`), or with neither,
  reading the path's own kind from the `progress` line itself. A node
  whose `meta.live` is malformed renders as before, never a crash.
- **electricity streams prompt replies too.** Ollama, the OpenAI-compatible
  adapter family, `openai` and `anthropic` stream by default on electricity
  the same way they already do on `cof` (#674): the same request bodies,
  the same assembled result for a success, a dropped-connection failure, or
  a mid-stream error; `runtime.adapters.<name>.stream: false` restores the
  old non-streamed request on either engine. A running prompt effect
  publishes `meta.live` and `--events`' own `progress` line on electricity
  too, and its `scripted` adapter now delivers a reply's `chunks` as
  deltas instead of folding them straight into the final text.
- **electricity runs the size trigger for decomposition.** A prompt effect
  whose rendered input exceeds its token budget now splits and runs on
  electricity the same way it does on `cof run`: the same pure splitter
  (list items, mapping entries, text at its own structure), the same
  split-reference picker, the same generated `loop`+`prompt` (and, for a
  reduce merge, `prompt`) plan — byte-identical YAML, down to the parts never
  appearing in it — and the same native `join`/`concat` merge or
  author-supplied `split.merge.template` reduce prompt. `runtime.complexity.
  splitting` and a prompt's own `split:` block no longer refuse the document
  up front.
- `--events`'s `run_start` line names the config file the run was started with (`cof run --config <path>`'s file name, `null` when none), on both `cof` and `electricity`.
- **Adapters can enumerate their models.** A new optional adapter hook,
  `list_models() -> list[str]`, reports what a backend offers — Ollama's
  installed tags (`GET /api/tags`), CyberDiner's tiers, Anthropic's current
  model strings. It is optional in the same sense as `check()`: call it
  through `circuitry.adapters.models.call_list_models`, and an adapter that
  does not implement it (or a backend that is not running) reports nothing
  rather than failing.
- **The TUI run launcher's model dropdown is populated from the selected
  adapter.** Models are fetched on a worker thread, merged with the
  config- and orchestration-derived options, and the list always ends with
  `custom…`, which swaps the dropdown for a free-text box accepting any
  model string — parity with `cof run --model`.
- **`cof list --models <adapter>`** prints the same data from the CLI
  (`--json` for scripts).
- **A running subprocess tool publishes its latest output.** `shell`,
  every plugin built on the shared subprocess helper (`awk`, `gh`,
  `imagemagick`, and the rest), and `ffmpeg` (not every plugin that runs a
  program — not the `agent` tool, which already has its own `meta.live`,
  nor `http`, which has no process) now carry `meta.live` while they run:
  the last 20 lines read so far on each of stdout and stderr, the current
  line shown as soon as it's read even before a newline ends it, cut to
  stay within 4 KiB of UTF-8 and decoded with invalid bytes replaced, plus
  the running raw-byte count on each — published at most once a second,
  removed before the node's final write so a finished node is unchanged.
  With no `--live-state`/state observer wired, the overhead is unchanged
  from before this feature. `osi`'s detail pane shows it as
  `── Output (live) ───`/`── Errors (live) ───` sections while the step is
  still running.
- **A run's name.** A top-level `name:` in an orchestration document says
  what the orchestration is called. It is a Mustache template rendered once
  against the run's resolved `input.*` when it starts; `--label TEXT` on
  `cof run` and `electricity run` is literal text that wins over it.
  Either way the result is cleaned (whitespace collapsed, control
  characters and escape sequences dropped, trimmed, cut at 64 characters)
  before it lands in `--events`' `run_start` (`label`) and in
  `runtime.last_run.label` in `--out`/`--live-state`, present only when the
  run actually has one. A malformed template is a `cof check` error; a
  render failure that reaches a run anyway warns once and the run continues
  with no name. `--resume` re-renders the document's name from the resumed
  inputs unless `--label` is given, and only the root document's own
  `name:` counts — a `use` child's is never surfaced. See [Labelling a
  Run](docs/orchestration-reference.md#labelling-a-run).
- Manual pages for `cof`, `electricity` and `osi`, and a `man` subcommand in each (`cof man [COMMAND]`, `electricity man [run]`, `osi man [watch]`).
- **`postgres` tool plugin.** Parameter-bound SQL and transactions against
  Postgres from an orchestration — `query`, `execute`, and a multi-statement
  `transaction`, all bound via psycopg 3 (never interpolated). A `dict`/
  `list` param binds as `jsonb`; results come back JSON-safe (`numeric` as
  an exact string, timestamps as ISO-8601). Credentials come from
  `DATABASE_URL`/the libpq env vars only, never config or params. A
  database error fails the effect (`ok: false`) with `meta.raw.sqlstate`
  and the message, and a transaction rolls back entirely on any statement's
  failure. See [`docs/plugins/postgres.md`](../docs/plugins/postgres.md).
- **`--events`: an effect's own `end` line carries its token counts and cost.** On both engines,
  the `end` line for a `prompt`, an `agent` tool, a named model-mode `if`/`while`'s own condition
  call(s), and a `tool` whose own base call spends tokens now carries `tokens_sent`,
  `tokens_received`, `tokens_cached_in`, `tokens_cache_write` and `cost_usd`, right after `ms`
  (and `error`), in that order — the same figures and the same presence rule
  `runtime.last_run.totals` already uses. For a finished run, the sum of every `end` line's own
  value for one of these keys equals that key on the run's own totals; while the run is still
  going, the lines written so far are the figures so far. A `use`, `dynamic`, a plain
  `loop`/`if`, an unnamed model-mode `if`/`while`, and a model-mode `expect:` check's own re-ask
  (nested at `meta.expect`, never reaching the totals either) carry none of them.
- **`pi` and `claude_code` prompts stream, and `meta.live` says what the model
  is doing.** Both adapters now read their coding-agent CLI's own event
  stream as it arrives and report each text or thinking delta, the way the
  other streaming adapters already do — `pi`'s own argv never changes
  (`--mode json` already prints one event per line); `claude_code` runs
  `--output-format stream-json --verbose --include-partial-messages` instead
  of plain `--output-format json`. With a JSON schema, Claude Code answers by
  calling a structured-output tool instead of ever writing a `text_delta`;
  its own `input_json_delta` events now count as reply text too, so the
  schema answer streams `meta.live` just like a plain reply does. The result
  is still parsed from the complete output either way, and
  `runtime.adapters.<name>.stream: false` turns streaming off for either,
  same as any other streaming adapter. A stream that ends before its own
  final event fails the attempt the same way an empty reply already does
  without streaming at all; the same rule now also applies when the whole
  of stdout parses as one JSON object outright.
  `meta.live` gains four keys, in order after the existing ones: `phase`
  (`"thinking"`/`"writing"`, published by `pi` and `claude_code` today —
  #868 tracks it for the rest), `thinking_chars`, `text_tail` (the last 400
  characters of the reply received so far, for every streaming adapter) and
  `thinking_tail` (`pi`/`claude_code` only, same as `phase`). Each is absent until there's something to say for it, and
  never present with `stream: false`. Both tails are live-only — gone with
  the rest of `meta.live` once the attempt ends, never written to
  `--events`, `--out` or a log — and are otherwise the text exactly as it
  arrives. Every other streaming adapter (`ollama`,
  the OpenAI-compatible family, `anthropic`, `scripted` with `chunks`) now
  reports `text_tail` too. Both engines publish the same keys in the same
  order.
- **An optional `label:` on any effect.** A Mustache template, rendered against the same context
  the effect's other templates see at that moment (inputs, earlier results, any enclosing loop's
  bindings), right when the effect starts. On a loop it renders at the start of *every pass*,
  against that pass's own bindings (`each.as`, `iter.index`), and names the pass — the loop's own
  `start` line carries no label of its own. Cleaned the same way a run's own label is (whitespace
  collapsed, control characters and escape sequences dropped, trimmed, cut at 64 characters) and
  the whole text additionally run through the same shape-based scrub every other text an event
  line or the state already carries goes through: a label that is exactly a token-shaped value is
  replaced wholesale, but a token embedded in a longer label is not recognized and is not
  redacted — a label is display text written to `--events` and the state, not a place for a
  secret. It never changes what runs: no
  path and no state key depends on it. A missing variable renders empty and warns about nothing,
  the same as any other template; a malformed `label:` template is a `cof check`/electricity check
  error, the same way every other malformed template is, or, if it still reaches a run unchecked,
  warns once and the effect runs anyway with no label.

  Shows up on an effect's own `--events` `start` line (`label`, right after `path`) and in
  `meta.label`, both only when the effect has one; a labelled loop also writes a `pass` line at
  the start of every pass whose own label isn't empty, and keeps every pass's label so far on
  `meta.pass_labels`. Both engines, same keys and order. See [Labelling an
  effect](docs/orchestration-reference.md#labelling-an-effect).
- **`ollama`, `anthropic` and the OpenAI-compatible family now say when the
  model is thinking.** `meta.live` gains `phase` (`"thinking"`/`"writing"`),
  `thinking_chars` and `thinking_tail` for these three protocols the way
  `pi` and `claude_code` already have them (#856): Ollama's own `thinking`
  field (`message.thinking` on the chat endpoint), the OpenAI-compatible
  family's `reasoning_content`/`reasoning` (a delta carrying both with the
  same text counts once), and Anthropic's own `thinking_delta` content
  blocks (a `signature_delta` and a `redacted_thinking` block carry no
  thinking text). `first_token_at` is set by the first delta of either
  kind, and `chars_received`/`tokens_received_estimate` count both. A
  server that sends no thinking field behaves exactly as before, except
  that `phase` now reads `"writing"` from its first text delta. The final
  `value` and `meta` are unchanged either way — thinking text is never part
  of the value, and the token figures still come from the provider's own
  usage — and thinking text stays live-only, gone with the rest of
  `meta.live` once the attempt ends, never written to `--events`, `--out`
  or a log. Text a server writes inside the reply itself (a `<think>` block
  in `content`/`response`) is not a thinking delta and stays exactly where
  it is today, in the value. Both engines publish the same keys in the same
  order.
- **`meta.live` says since when the model has been thinking or writing.**
  Two more keys, published alongside `phase`/`thinking_chars` by every
  adapter that already publishes those (`pi` and `claude_code` today):
  `phase_started_at`, when the current unbroken run of `phase` began (the
  first delta of either kind, or the first delta after the kind last
  changed — equal to `first_token_at` in the first phase), and
  `thinking_ms`, whole milliseconds spent in thinking phases that have
  already ended (`0` while the first thinking phase is still running).
  Each is absent exactly when the key next to it is (`phase_started_at`
  with `phase`, `thinking_ms` with `thinking_chars`), live-only like the
  rest of `meta.live`, and the same on both engines. A retry or a fallback
  attempt starts both over, the same as the other live keys.
- **`cof validate` reports advisory warnings.** Deprecated alias spellings
  (`type: conditional`, `flow: cot`, …) and effects named after an effect type
  (`use`, `loop`, `if`, `dynamic`, …) are now named by the validator, with the
  path of the offending effect and the canonical spelling to use instead.
  Warnings are advisory only: they never change `ok` and never change the exit
  code. They surface through `cof validate` / `cof check`, the TUI Validate
  view, and the MCP `validate_orchestration` tool (whose result shape already
  declared a `warnings` key).
- **Two `learn/` files for the `http` and `service` tools.** `learn/http` makes one `http` call to a URL given as an input, checked with `expect: "meta.status_code == 200"` and retried with `retries` (a 5xx is retried, a 404 fails at once), and reads the response's status, its `Content-Type` header and its parsed body with one `cel` step, with no model call (`cof run learn/http -e url=...`). `learn/service` starts `python3 -m http.server` on 127.0.0.1 with the `service` tool inside a `dynamic`, fetches a page from it with `http`, and stops the server in the dynamic's `finally:` block whether the fetch succeeds or fails (`cof run learn/service -e port=8800`).
- **`osi`'s ETA adds up what is usually left of the run, and is the same on
  every screen.** It is now plus the rest of the running step and the usual
  time of each step after it. A step that did something in fewer than half of
  the past runs is named beside it: `ETA 17:49:29, +17s if fix runs (4 of
  10)`. It needs three successful runs of the document, of any version.
  (#941)
- **The `agent` tool records when each turn ran and its cached input.** Next to `turn_tokens`, an agent step's `meta.raw` and `meta.live` hold `turn_started_at` (when each turn started) and `turn_cached_tokens` (how much of its input was read from cache), on `cof` and electricity (#955).

### Fixed

- **`tool` and `use` effects inside conditional branches, and `use` inside loop bodies, were silently skipped.** `ConditionalRuntime`'s dispatch chain handled `prompt`/`dynamic`/`if`/`loop`/`reflector` and then fell through: a `tool` effect in a branch wrote nothing to the store, was recorded as executed, and the run reported success. `LoopRuntime` had the same gap for `use`. Both now dispatch the full effect set and raise on an unhandled type, matching `DynamicRuntime`.
- **A prompt effect's pre-dispatch `meta.model` now reflects a per-effect
  `model:` override.** It previously recorded only the run's default model at
  that point — even when the effect declared its own — and was corrected to
  the actually-resolved model only after a successful dispatch. An observer
  reading the node before dispatch (`on_effect_start`, `--explain-routing`)
  now sees the same model the adapter attempt chain is about to use. A new
  `meta.model_reason` (`explicit` or `default`) records which one it was.
- **`use` children are no longer invisible to observers.** `core/use.py` built its child `Store` without the parent's `on_write` / `on_effect_start` / `on_effect_complete` callbacks, so every effect inside a `use` — inline or referenced — ran unseen by `--live-state`, the TUI, and every persistence plugin: an orchestration could sit on a single `use` row for minutes with nothing to show for it. The child store now inherits all three, with child effect paths namespaced under the parent's node (`prime.<use>.<child effect>`), composing to arbitrary depth for a `use` inside a `use`. The `use` effect also fires its own start/complete pair, so the child events have a node to nest under and the pairs stay bracketed on every exit path (dry run, child failure, `on_error: skip`/`continue`). Child *state* isolation is unchanged: the child keeps its own store and its explicit `inputs:`/`outputs:` mapping — snapshots mirror the child's effects into a **copy** of the parent's state for observers only, never into the parent's namespace.
- **The TUI's run tree grows rows for `use` children.** A `use` runs another orchestration, so its inner shape is nowhere in the file being run — the tree now reads those rows off the mirrored state instead, one per child effect and per grandchild for a `use` inside a `use`. In declared-outputs mode they collapse back to the single `use` row when the child lands and the mapping replaces the mirror.
- **Whole-run snapshots, not fragments.** `on_write` published whichever subtree the write happened in, so a nested `dynamic` (or a loop body's parallel merge) overwrote `--live-state` with a rootless fragment — the TUI, which looks for `prime`, saw a run with no effects at all. `Store` now carries a reference to the run's root state and every publisher hands observers the whole-run snapshot.
- **Configured complexity weights all reach the scorer.** The config surface and
  the scorer named three of the seven signals differently — `prompt_type` /
  `output_schema` / `structural_position` in
  `runtime.complexity.scoring.weights` against `output_type` / `schema_shape` /
  `structure` inside the scorer — so tuning any of those three changed nothing
  and reported nothing: the scorer discarded the unknown name with a warning and
  fell back to its own default. The scorer's signals are renamed to the
  configured names, which are now the only names: one vocabulary shared by the
  config block, the breakdown, `meta.complexity.signals`, and the TUI's
  breakdown pane, with no translation at any call site. The valid names come
  from `circuitry.core.complexity.SIGNAL_NAMES`, which config resolution
  validates against, so the two tables cannot drift apart again. A misspelled or
  stale weight name — including the scorer's three former spellings — fails at
  config resolution with a message listing every valid signal, before the run
  starts.
- **Lint.** Fixed the 14 `ruff` findings on `main` left behind by #84 and
  #122 — implicit string concatenation inside `GENERIC_TEMPLATES` in
  `services/idea-farm/farm.py` is now parenthesized, and the two
  deliberately-formatted word blocks (`STOPWORDS`, `GENERIC_HOME_WORDS`) and
  the two `"\n".join([...])` test fixtures in `tests/service/test_idea_farm.py`
  keep their readable, multi-line form instead of collapsing to one long line.
- **`mypy src` is now clean under `pip install -e ".[tools]"`.** Fixed 8 pre-existing type errors in `plugins/python_eval.py` and `plugins/html_extract.py` that only surfaced with the optional `RestrictedPython`/`beautifulsoup4` deps installed — they were invisible to CI, which installed the package without `[tools]`. The `sandbox`/`mode` and HTML-node/attribute paths now carry real types instead of the implicit `Any` those extras had been masking.
- **The TUI's complexity signal breakdown now renders for real runs.** `core.prompt._complexity_meta` persists `meta.complexity.signals` as a mapping keyed by signal name (so a CEL condition can address `signals.prompt_size.contribution` by path), but `tui.complexity.read` only accepted the list shape `ComplexityScore.to_dict()` produces for `cof score`. The two shapes are both legitimate — one for CEL path addressing, one for `cof score`'s wire format — so the reader now accepts either; the inspector's signal-breakdown pane was showing "no signal breakdown recorded" for every real run before this fix.
- **TUI profile editor no longer drops per-effect `routing` overrides on save.** `EffectOverride` was hard-coded to `model`/`provider`/`enabled`, so opening a profile that carried `effects.<path>.routing` (added in #148) and saving it silently dropped the key. `routing: false` and `routing: "<band>"` now round-trip through load, save, and `duplicate` unchanged.
- **Test suite is now hermetic to the developer's global config.** A real `~/.config/circuitry/config.json` (e.g. one with a restrictive `enabled_adapters` allowlist) used to leak into any test that went through `resolve_config()`, `find_config_path()`, or the CLI's last-run stash, since `circuitry.cli.config`/`last_run`/`app`/`setup` each bind `GLOBAL_CONFIG_DIR`/`GLOBAL_CONFIG_PATH`/`LAST_RUN_PATH` from `Path.home()` at import time — 25 tests failed on any machine with such a file, though CI stayed green because runners have no global config. An autouse fixture in `tests/conftest.py` now redirects all of those bindings to a per-test temp directory; tests that intentionally exercise config discovery tiers opt out with `@pytest.mark.real_config_discovery`.
- **Ollama's curl exit-28 (timeout) no longer claims the server is unreachable.** `adapters/ollama.py` treated curl exit 7 (couldn't connect) and 28 (`--max-time` elapsed) identically, so a large local model that needed longer than the timeout to answer got told to run `ollama serve` — actionable advice for the wrong problem. Exit 7 keeps the "start the daemon" hint; exit 28 now names the actual next step: raise `runtime.adapters.ollama.timeout_seconds` or use a smaller/faster model. `runtime.adapters.<adapter>.timeout_seconds` (120s default, resolved generically for every curl-based adapter — ollama, openai, together, perplexity, nvidia_nim, ai21, databricks, and friends) now also has its provenance recorded in `effective_settings.sources`, the same way model/adapter/persistence/complexity already are.
- **`cof run --decompose-out` now persists rejected planner payloads.** A
  `planner_failed` decomposition whose planner actually returned a payload
  that failed the `{say, chunks, yaml}` envelope schema (e.g. a bare JSON
  array) is written to disk as `<run_id>__<effect_path>.rejected.yml` (or
  `.rejected.txt` when the payload doesn't parse as YAML/JSON) — that raw
  payload was previously discarded even though it was the most readable
  record of what went wrong. A planner failure with no payload at all
  (timeout, adapter error) still writes nothing.
- **Decomposition input inference no longer leaks the `runtime`/`prime` framework namespaces into the planner's source interface.** `_describe_inputs` enumerated every top-level key of an effect's render context to build the `<<< BEGIN SOURCE INTERFACE >>>` block the decomposition planner reads, excluding only `prime` and `_`-prefixed builtins — `runtime` was not excluded. A source template that read only `{{topic}}` could produce a planner prompt listing `inputs: [runtime, topic]`, and the planner dutifully emitted `interface.inputs.runtime: {type: string, required: true}` on the generated orchestration — a phantom input a human would never supply when re-running a persisted plan standalone. `_describe_inputs` now prefers the namespaced `input` root (#86/#155's `input`/`prime`/`runtime` state contract) when present, since only that namespace ever holds genuine caller-supplied values, falling back to the legacy exclude-known-namespaces listing (now also excluding `runtime`) for a context built without the `input` wrapper.
- **`-e` overrides on top of an already-namespaced `--state` file now land
  under `input`.** `-e` values were merged into the loaded state before
  `migrate_legacy_state` ran; when the `--state` file was itself a namespaced
  snapshot (e.g. a prior `--out`), its existing `input` key short-circuited
  the lift and the fresh `-e` key stayed stranded at the root, unreachable
  via `{{input.<key>}}`. `-e` overrides are now merged directly into the
  loaded state's `input` namespace at the CLI merge site, still winning over
  any existing `input.<key>` from the file.
- **Curation examples now use `{{input.*}}` for caller-supplied values.** Several bundled orchestrations (`learn/hello`, `learn/cyberdiner_hello`, `patterns/critique_refine_loop`, `patterns/classify_then_route`, `patterns/parallel_then_judge`, `recipes/comic_strip`, `agents/improver`, `agents/improver_judge`, `agents/meta_orchestrator`) read caller input via the pre-namespace bare form (`{{name}}`), which silently rendered empty against real `-e KEY=VALUE`/`--state`/`use.inputs` input. They now declare `interface.inputs` and reference `{{input.<name>}}`, so `cof check` catches any regression via the existing bare-reference validator. Added a regression test that renders every curated example's templates against a synthetic `input` namespace and fails on any empty render of a declared input.
- **surrealdb plugin: scoped users can authenticate.** `_authenticate()` in
  both the `surrealdb` tool plugin and the `surrealdb` persistence runtime
  plugin now includes `namespace`/`database` in the `signin()` payload,
  trying the most specific scope first (namespace + database, then namespace
  only, then a bare payload) and stopping at the first one the server
  accepts. Previously the payload never carried `namespace`/`database`, so
  only ROOT users could authenticate — a user defined `ON NAMESPACE` or
  `ON DATABASE` was always rejected.
- **Preflight no longer hard-fails a run over a credential an optional effect doesn't need.** `cof check`/`cof run` walked every `adapter`/`provider` an orchestration referenced as a hard dependency, so a single `prompt` effect marked `on_error: skip`/`continue` with no credentials configured for its adapter failed preflight for the *whole* orchestration — even though the effect was designed to skip cleanly and the run would otherwise complete fine. Preflight now classifies an adapter as a **soft** dependency when every effect that uses it tolerates failure: a missing credential downgrades to a warning naming the effects that will skip, `cof check` passes, and `cof run` proceeds with those effects' `value` left `null`. An adapter with even one effect lacking `on_error` handling stays a hard dependency, and the preflight error now names that non-skippable effect directly (useful in the mixed case: one skippable effect and one not, on the same adapter). `--skip-preflight` semantics are unchanged. See `learn/optional_inference.yml` for a worked example.
- **`use` composed failures are no longer silently swallowed.** A child effect's own `on_error: skip`/`continue` absorbs its exception at that effect's level, which used to leave the composing `use` node's `meta.error` at `null` with no trace anywhere else in the run — a composed failure was indistinguishable from a healthy result unless a caller happened to also map that specific field through `outputs:`. The `use` node now sets `meta.child_errors` to a list of `{path, error}` for every effect anywhere in the child's tree (any nesting depth, including through further `use:` effects) whose failure was swallowed this way, or `null` when nothing was. Investigated as issue #199's reported hypothesis that a `use:`-composed child re-resolves its config from disk (so a runtime-injected MCP server, adapter, or plugin declared only in the user-level `~/.config/circuitry/config.json` would be invisible to it) — traced every effect runtime (`dynamic`, `conditional`, `loop`, `reflector`, `use`) and added a regression test matching the reported repro; the parent's already-resolved `runtime.*` config is reused verbatim at every nesting depth in the current codebase, so that specific hypothesis did not reproduce. `meta.child_errors` closes the actual observability gap the bug report was chasing regardless of the root cause on the caller's side.
- **`use: {path: ...}` composed across directories now resolves.** `_resolve_orchestration`'s documented "parent-orchestration-relative" fallback (also advertised in the error message) read `runtime_config["_orchestration_dir"]`, but nothing in the codebase ever set that key — dead code found while investigating #199. A `path:` (or the deprecated `orchestration:` field) pointing at a file next to the *referencing* orchestration, rather than the process's cwd, failed to resolve whenever a run's cwd differed from that file's own directory — a real-world trap for any project that organizes orchestrations into subdirectories and composes them with relative `path:` values (confirmed repro: `circuits/evaluate-image.yml` with `use: {path: parts/candidates.yml}`, run as `cof run circuits/evaluate-image.yml` from the project root). `_orchestration_dir` is now seeded from the root orchestration file's own directory at the top-level CLI/API load site, and re-derived at each `use:` boundary to the *child's* own directory as composition descends — an inline `use` has no file of its own and simply inherits whatever directory was already in effect. Threaded as a per-child value on the same fresh `runtime_config` copy `#211` introduced for `_use_call_stack`, so it stays race-free across concurrent `flow: tree` siblings.
- **MCP plugin `parse` modes.** `parse: auto` now attempts to JSON-decode
  the joined text content when `structuredContent` is absent (many real MCP
  servers return JSON as a single text block instead of structured content),
  falling back to plain text when it isn't valid JSON or isn't an object/array
  — structured → JSON-in-text (object/array only) → text. `parse: json` no
  longer raises on an `isError` response whose text isn't JSON; it returns
  `value: None` and surfaces the error via `stderr`/`exit_code: 1` like the
  rest of the error contract, raising only when a *successful* response
  fails to parse.
- **`use` cycle detection no longer false-positives under `flow: tree`.** `_use_call_stack` was one list held in `runtime_config`, a dict shared by every runtime in a run; tree-flow iterations execute concurrently on a `ThreadPoolExecutor`, so sibling iterations `use`-ing the same child pushed the same identity onto that shared list and saw each other as ancestors — every iteration after the first raised a false `RecursionError`, making parallel composition of `use` inside `each`/`flow: tree` (or a decomposition chunk that itself runs in a tree loop) unusable. Both `use` and runtime decomposition now derive the call-stack per call-path — a snapshot of the parent's stack plus the current identity, handed down through the child's own `runtime_config` — instead of mutating shared state, so concurrent branches no longer collide, at any nesting depth. Linear self/mutual-recursion detection (`A → B → A`) is unchanged.
- **`--verbose` no longer double-prints `use` effects, and their lines now carry loop context.** `use` owned its own start/done/error console lines but was never exempted from the dispatcher's generic per-effect line in `dynamic.py` and `loop.py`, so every `use` result printed twice — once with its `label | elapsed` and once without. `use` is now treated like `prompt`/`tool`: the dispatcher skips its own line and routes `cb_start`/`cb_done`/`cb_error` into `UseRuntime`, so there is exactly one start line and one result line per invocation, and a `use` inside a loop body picks up the same `[N]` iteration suffix prompts and tools already get. The invoking `use`'s display name (name plus any `[N]`) is also threaded into the child orchestration as a label prefix, so a child effect's own line — including inside a nested loop — reads e.g. `read_canvas tile [2] [0]` instead of an unattributed `read_canvas [0]`. `flow: chain` output is unchanged apart from the removed duplicate line.
- **`python_eval`: subscript and augmented assignment no longer raise `NameError`.** RestrictedPython rewrites `x[k] = v` to `_write_(x)[k] = v` and `n += 1` to `n = _inplacevar_('+=', n, 1)`; the plugin now wires up `_write_` (`full_write_guard`) and `_inplacevar_` guards, so item assignment on `list`/`dict` and augmented assignment of names work as expected, while writes to non-container objects and in-place mutation of protected objects via `+=`/`-=`/etc. are still rejected. `inputs` are also now mirrored into the sandbox globals so they resolve correctly inside nested comprehensions, not just at the top level.
- **`each` loops no longer silently truncate at `max_iterations`.** An `each` loop's collection length is known before the first pass runs, so a collection bigger than `max_iterations` was never a runaway the way an unbounded `while` can be — the runtime used to just process the first `max_iterations` elements and stop, leaving the run green with no record of the unvisited elements. `LoopRuntime` now fails such a loop at start by default, naming both numbers in the error (`each loop 'raster': collection has 144 items but max_iterations is 100 — ...`); set `each.truncate: true` to opt back into the old behavior, which now records `termination: max_iterations_reached` plus `termination.unvisited` on the loop node instead of staying silent. `while` keeps `max_iterations` as its safety floor, but a run that stops because the cap was hit — rather than the condition becoming false — now records `termination: max_iterations_reached` and prints a warning under `--verbose`. Note for anything reading `termination.reason`: the old value for this case was the bare string `"max_iterations"`, now renamed to `"max_iterations_reached"`.
- **`--verbose` now labels a prompt effect with the adapter it actually
  dispatches to, not the run's default.** A per-effect `provider:` (in YAML
  or overlaid by a profile's `effects.<path>.provider`) previously showed the
  run-default adapter in the start/running/completion lines, only becoming
  correct by accident when the primary provider failed and the run default
  answered as a fallback. The verbose label is now derived from the same
  attempt chain dispatch uses, and the completion line names whichever
  adapter actually answered — with the failed primary still visible (e.g.
  `ollama ✗ → cyberdiner · cheap`) — so it always agrees with `meta.adapter`.
- **Loop `each.in` accepts an enclosing loop's binding.** `each.in: s.crops` inside a loop whose `each.as` is `s` now passes `cof check` and iterates the bound item's array — the same scope `use` inputs written `{from: ...}` already resolve against (#218/#219) — instead of requiring a child circuit per outer item. A root that names no namespace or binding in scope still fails `cof check`, and the error now lists the loop bindings in scope. (#221)
- **`GenericSubprocessTool`'s missing-binary message now names the real setting.** A binary-wrapping tool plugin that can't find its executable at run time used to say to "override the plugin's binary path" — no such override existed. It now points at `runtime.plugins.<name>.binary`, the setting introduced in #222. (#222)
- **`if` branches inside a loop body can see their own earlier steps.** A
  branch step used to render a sibling from earlier in the same branch as
  empty — and a CEL condition inside the branch couldn't see it either —
  whenever the `if` sat inside a loop body, in both `chain` and `tree` flow,
  `then` and `else` branches, and `if`s nested inside a branch. Nothing
  warned; the run exited `0` with silently empty data. `ConditionalRuntime`
  now rebuilds the branch's context after each step, the way a loop body
  already does for its own steps, instead of handing every branch step the
  same snapshot taken before the `if` ran. This also applies to a named `if`
  at the top level: a branch step now shadows a same-named root step inside
  the branch, the same rule a loop body's own steps already followed.
- **Orchestration reference has one source of truth.** `docs/orchestration-reference.md` is now the only place the orchestration reference is edited; `scripts/sync-bundled-docs.py` writes the byte-identical bundled copy at `src/circuitry/bundled/docs/orchestration-reference.md`, and a test fails naming the script when they drift.
- **`cof run` reports a typo'd document-level default adapter the way
  `cof check` does.** `run()` built the run-default adapter —
  `build_adapter(adapter_name=...)` — before preflight ran, so a document's
  own `adapter: opneai` with no per-effect override failed with the
  factory's raw `ValueError` instead of preflight's structured report.
  Preflight now runs before the run-default adapter is built, so `cof run`
  and `cof check` fail the same way for the same file. Preflight only sees
  an orchestration's own `adapter:`/`provider:` references — a typo in a
  profile, `config.json`'s `default_adapter`, or `--adapter` still surfaces
  as the factory's raw error, in both `cof run` and `cof check`.
- **Saved state: every writer stores a loop's `last` by reference.** `--out`/`--print`/`Store.dump_json`/the `--live-state` mirror already wrote a loop's `last` as `{"$ref": "iter_N"}` instead of a second full copy of its final pass (#220); persistence backends (postgres, sqlite, mongodb, jsonl-file), the runtime-plugin snapshot exporters (s3, gcs, azure-blob, r2, mongodb, dynamodb, firestore, couchdb, elasticsearch, opensearch, redis, memcached), and MCP run-state responses now write the same reference form. Everything that reads saved state back already relinks it, so readers see the same state as before.
- **MCP `RunManager` quiescence is event-based, not time-based.** `start_run` no longer guesses "settled" from a fixed debounce window — a `flow: tree` loop or a parallel `dynamic` now tells the run manager exactly how many branches it is about to dispatch before any of them start, so `start_run` waits for a real signal (all expected branches registered, or the run went terminal) instead of racing a scheduling delay. `submit_response` now waits specifically for the answered prompt id to leave `pending_prompts` (or the run to go terminal), so a client re-reading state can never see the prompt it just answered as still current.
- **The branch-count signal now reaches a `flow: tree` nested inside another tree branch or a `use:` child**, accumulates across multiple dispatches instead of overwriting, is bounded by `max_concurrency` (the real ceiling on how many branches can ever be concurrently pending, not the total item count), and is lowered again as each dispatched branch finishes — including one that never registers a prompt at all (a tool-only branch, a `when:` skip). `submit_response` also now waits for the *next* settle point after the answered prompt is popped, not just the pop itself, so a chained prompt effect's reply is already visible in the return rather than requiring a client-side poll.
- **A loop's `collect` no longer drops the last pass or inserts a stray `null`
  for a failed one.** `collected` was assembled by walking `iter_0 ..
  iter_{iteration_count-1}`, where `iteration_count` only counts passes that
  ran to completion — so under `on_error: continue` (either flow) or
  `flow: tree` with `on_error: break`, a failed pass's own `iter_<N>` node
  (value `null`, an error in `meta`) fell inside that range and was collected
  as a stray `null`, while the walk's shortened upper bound dropped the last
  genuinely completed pass instead. `collected` now tracks, as the loop runs,
  exactly which pass indices this run itself completed, and reads only those
  — not the `iter_<N>` keys sitting on the node, which can include an older
  run's passes when the node is reused (a named loop inside an unnamed outer
  loop, or a `--state`/persistence-resumed run). A failed pass is excluded
  entirely — the same contract a disabled collect target already had. The
  loop's `meta.failed_passes` now lists the indices of every pass that
  failed.
- **A reflector's planning prompt now sees the run's root `goal` and effective settings.** The `{goal}`/`{context}` slots in the built-in planning prime (`REFLECTOR_PRIME_V1`) read `prime.goal.value` and `runtime.effective_settings` from the `Store` the reflector itself runs in, which holds the reflector's own container (`prime`, or deeper under a loop/dynamic/conditional) rather than the run's root — both slots always rendered empty. They now read `Store.true_root_state`, a reference to the whole-run state dict that `Store` propagates through every kind of nesting, including the per-branch isolation a `flow: tree` dynamic or a parallel loop applies to its own `root_state` — so a reflector sees the real root regardless of how deep it is nested or how its container runs its children. `{goal}` is the value of a top-level effect named `goal` (`prime.goal.value`); `{context}` is a concise, redacted summary of `runtime.effective_settings` — `model`, `adapter`, `plugins` — passed through `cli.redaction.redact` and capped at 2000 characters, never the full settings object and never a secret.
- **`collect` on an unnamed loop is now a `cof check` error.** Collected
  values are written under a named loop's own node, which an unnamed loop has
  none of — `cof check` used to pass and the run silently aggregated nothing.
  It now fails with a message naming the fix: give the loop a `name`.
- **A `while` loop's `mode: cel` condition can now read `state.iter.index` and
  `state.iter.count` as documented, without the context leak that used to be
  the only reason either one meant anything.** `cof check` already allowed
  `state.iter.index` in a `while` condition, but it was never resolvable on
  its own — the loop set the `iter` binding by mutating its own context in
  place, right before running a pass, and that mutation leaked onto whatever
  dict it was given (fixed by #260 part 1). As a side effect of that leak,
  the *next* check read the previous pass's index, one check behind, so a
  condition written as `state.iter.index + 1 < 3` worked, by accident, as
  "run at most 3 passes" — but only at the root, where the leak landed on
  the run's own state rather than clobbering an enclosing loop's binding.
  `state.iter.index` now resolves on its own, correctly, in every scope: the
  index of the *last finished* pass, `-1` on the check before the first
  pass, `N - 1` once `N` passes have run — the same number the leak used to
  produce, so `state.iter.index + 1 < 3` keeps meaning what it always meant.
  `state.iter.count` is the same count without the `-1` offset (`0` before
  the first pass, `N` once `N` have run) — the recommended, uncompensated
  spelling for new conditions: `state.iter.count < 3` reads the same as
  `state.iter.index + 1 < 3`.
- **Yes/no and numeric model answers are read leniently instead of misread.**
  `prompt_type: boolean`/`number` and model-mode `if`/`while` conditions
  matched replies exactly (`"yes"`, `"true"`, `"1"`, `"y"`; bare `int()`/
  `float()`), so an ordinary reply like `"Yes."` or `"42."` silently decoded
  to `null` (`boolean`/`number` prompts) or was read as **no** (`if`/`while`,
  taking the wrong branch or stopping the loop) — nothing raised, so retries
  never helped. A shared parser (`core.answers`) now strips surrounding
  quotes/markdown and trailing punctuation before reading the leading token:
  `"Yes."`, `"yes, because …"`, `"**TRUE**"`, `"Y"` parse as true; `"42."`,
  `"3.5"`, `"-1"`, `"1e3"` parse as numbers; a reply that still doesn't
  parse — `"maybe"`, `"about 42"`, `"42 degrees"` — **raises** instead of
  guessing, so `on_error` and `retries` apply. The raw
  reply is recorded on `meta.answer` for boolean/number prompts and for
  model-mode `if`/`while` (with `meta.adapter`/`meta.model` alongside it).
- **A prompt's `params`, `deterministic`, `timeout_ms`, `assets` and message
  roles now reach the adapter.** They used to be accepted, documented and
  silently ignored. `params` maps `temperature`/`max_tokens`/`stop` to each
  provider's names and passes every other key through (ollama `options`, the
  OpenAI-style and Anthropic request bodies). `deterministic: true` means
  temperature 0, plus a fixed seed on ollama and openai. `timeout_ms` is a
  per-attempt budget capped by the adapter's timeout. `messages` go out as real
  turns with a real system message. Image `assets` (a local path or a URL)
  are sent by ollama, the OpenAI-compatible family and anthropic; state
  records only the path, size and sha256. `meta.finish_reason` is recorded,
  and a reply cut off at the length limit adds a `meta.warnings` entry.
  Adapters that cannot use an option run as before and name what they
  ignored, and `cof check` warns when an effect's adapter cannot send its
  images. Out-of-tree adapters keep working: `generate()` gains an optional
  `options` keyword, passed only to adapters that accept it.
- **`dynamic` effect fields now take effect.** `max_concurrency` bounds the worker pool on `flow: tree` (unset still runs every child at once); `stop_on_error: true` cancels tree children that have not started yet once one fails; `on_error: skip`/`continue` isolate a failing dynamic from its own parent instead of always propagating; `labels` are recorded on `meta.labels`. Previously all four were schema-valid and documented but silently dropped by the compiler.
- **`reflector.max_effects` is now enforced at run time**, not just suggested to the planning model. A generated plan with more top-level effects than the cap is treated as an invalid plan — the same path a plan that fails to parse takes — naming the count and the cap. Plans are never truncated to fit.
- **Parallel work is visible while it runs.** Every effect inside a `flow: tree`
  loop or a parallel `dynamic` now fires `on_effect_start` / `on_effect_complete`
  at its full path (`prime.lp.iter_3.step`) as it starts and lands, so effect
  observers, runtime plugins and the TUI see each iteration or branch as it
  happens instead of nothing until the container finishes, and `--live-state`
  shows finished iterations while the loop is still running. Iterations keep
  their isolated state and are still merged in index order. These hooks now
  arrive from worker threads; a plugin that keeps state across calls needs a
  lock. Named `if` and `reflector` effects now fire their own balanced start /
  complete pair, failures included, as `docs/plugins.md` describes.
- **Fresh run identity on every run.** `{{_run_id}}` and `{{_timestamp}}` are now assigned unconditionally at run start instead of `setdefault`, so a run started from `--state` (a prior run's saved output) or resumed from a persisted snapshot gets its own id and timestamp instead of inheriting the first run's — fixing output paths and other templates built from them silently colliding across reruns.
- **A model-mode `if`/`while` with no separate `prompt` effect no longer
  crashes with a misleading "tool-only orchestration" error.** `mode: model`
  is the compiler's default for an `if`/`while` condition, but the check
  that decides whether a run needs a real adapter only counted
  `PromptDefinition` instances, so a document whose only model use was a
  model-mode condition got the no-op adapter and crashed the moment the
  condition called `generate()` — worse, under `on_error: continue`, the
  failure was silently swallowed and the `else` branch taken with no
  explanation. A document with a model-mode condition now gets a real
  adapter — and preflight checks it — the same as one with a `prompt`
  effect.
- **The top-level `interface.inputs` contract is enforced everywhere a document runs, not just as a `use` child.** `cof run`, the SDK's `run_orchestration`, the REST trigger, MCP's `run_orchestration`, and the scheduler now all check `required`/`type` through one shared function before anything executes — a missing `required: true` input fails with the same message a `use` child already got, a declared `type` is checked, and a CLI `-e` value or a `use` input rendered through Mustache is coerced to it (number, boolean; JSON for array/object). A declared `type: string` input given a number- or boolean-looking CLI `-e` value keeps the exact text the caller typed (so `-e start=06` stays `"06"`, not the int `6`); a `{from:}`/`-e`/state-file value that resolves to `null` is treated as absent (the `default:` applies, or the key drops) instead of failing the type check. Undeclared extra inputs still pass through unchanged. `interface.inputs` also gains a `default:` key, applied when the caller omits that input, at the top level and for `use:` children alike. A missing `--state` file is now a hard error (`state file not found: ...`) instead of silently running with empty input.
- **`cof` commands show library warnings.** The CLI now attaches a stderr handler to the `circuitry` logger (`WARNING` by default, `INFO` under `--verbose` where a command has it), so a malformed global/project config, a failed tool param render, a plugin hook failure, or a skipped inline schema validation — previously swallowed by the library's `NullHandler` — reach the terminal. Stdout stays clean for `--json`/`--print`, and nothing the CLI already prints is duplicated.
- **Tool timeouts actually bound a tool.** A sub-second `timeout_ms`
  (e.g. `500`) used to floor to a 0-second timeout — `subprocess.run` failed
  instantly, curl's `--max-time 0` meant *no* limit, and `urlopen(timeout=0)`
  failed instantly too, three different wrong behaviors depending on the
  plugin. It now rounds up to at least one second. Tools also no longer
  inherit the run's LLM adapter timeout (`runtime.adapters.<name>.timeout_seconds`,
  default 120s): they get their own budget, `runtime.tools.timeout_seconds`
  in config, defaulting to 300s and set independently of whichever adapter
  the run happens to use.
- **`python_eval` can no longer hang a run forever.** Its RestrictedPython
  sandbox ran in-process with no way to interrupt a tight loop
  (`while True: pass`) or runaway allocation from the outside, so
  `timeout_ms` had no effect on it. It now runs in a forked child process
  with the same compile-time guards as before, killed on overrun (wall-clock
  deadline, plus best-effort `RLIMIT_CPU`/`RLIMIT_AS` where the platform
  actually enforces them) with a clear timeout error. The parent and child
  talk over a `Pipe` the parent drains before joining, rather than a
  `SimpleQueue`: reading only after the child exits could hang forever (a
  crash, OOM-kill, or the CPU limit racing the wall clock all leave the
  child dead with nothing read) or spuriously time out a real result larger
  than the OS pipe buffer. The memory cap now floats relative to the
  child's own usage at fork time instead of an absolute number that could
  already be below it. `rss`, `wikipedia`, `whois`, `discord`, and
  `web_fetch` — the other tool plugins that do unbounded network work and
  previously discarded the budget entirely — now honor it too; see the
  `tool` effect's Timeout section in the orchestration reference for the
  full list of which plugins do and don't. Two related behavior changes:
  `python_eval`'s result and any mutations to `inputs` must now be
  picklable, since they cross a process boundary; and `rss` now raises on
  an HTTP error from the feed URL instead of returning a soft `bozo`
  result, since fetching is no longer left to feedparser itself.
- **`cof gen` no longer writes output that fails its own `cof check`.** The
  preamble-stripper only matched an uncommented `effects:`/`adapter:` line at
  column 0, so a model echoing the bundled examples' own `# effects:`-commented
  header produced an unparseable `{raw: ...}` fallback file. `cof gen` now
  checks its output with the same checks `cof check` runs before writing
  anything; a document that fails prints the errors (escaped against Rich
  markup) and any warnings, exits non-zero, and writes nothing. The
  whole-text parse tried first (for a bare document) is now accepted only
  when every top-level key is one the schema recognizes — a reply like
  "Here's the YAML:" followed by a fenced document otherwise parses, once
  fences are stripped, as a valid mapping with the preamble line as a bogus
  key, which is reported as a warning rather than caught. The check's own
  temp file now uses `tempfile.mkstemp` (same symlink-safe approach as
  `--live-state`) with the suffix chosen from `--format` rather than from
  `--out`'s extension.
- **`cof wizard` no longer crashes with a raw traceback** when a turn's
  orchestration run fails (e.g. a small/quantized model returning non-JSON
  for a schema'd prompt effect). `CircuitryExecutionError` is now caught and
  printed as a clean `Error:` line with exit code 1, matching the existing
  `InvalidDraft` handling in the same command.
- **`cof init`'s generated `hello.yml` no longer silently drops
  `-e name=...`.** It used `{{name}}` instead of `{{input.name}}`, with no
  `interface.inputs` to catch the mismatch. It now also needs no model, no
  network, and no API key to run, using a bundled zero-dependency `regex`
  tool effect instead of a prompt effect.
- **The TUI's Doctor and Settings screens no longer crash the whole app on a missing or broken config.** `load_diagnostics()` now resolves config via `resolve_config()` (the same layered resolution `cof doctor` uses), so a *discovered* broken config — an unreadable global or project config file — degrades to a warning instead of raising. A config named explicitly — `--config` or `CIRCUITRY_CONFIG` — still raises `ConfigError`, but the Doctor/Settings screens now catch it and show the error in the panel instead of letting it propagate into Textual's message pump and kill the session; `cof doctor` reports the same error as an `Error:` line with a non-zero exit, never a traceback.
- **Loop and effect state hygiene: three related fixes.**
  - A `while` loop no longer writes `_loop_index`/`iter` onto the context it
    was given. It now builds a per-pass overlay the same way `each` already
    does, so a root `while` loop no longer leaks a stray `_loop_index`/`iter`
    into saved state, and a `while` loop nested in another loop's body no
    longer clobbers the outer pass's own `_loop_index`/`iter` for later steps
    in that same pass.
  - `on_error: continue` now nulls an effect's `value` and clears
    result-bearing `meta` left from an earlier pass, in `prompt`, `tool` and
    `use` — matching `on_error: skip`, and the guidebook's documented
    contract that the two are the same leaf-effect degradation. Before this
    fix, a reused node (most commonly an unnamed loop's later pass) could show
    a previous pass's value and `meta` fields (e.g. `retries_used`,
    `decomposition`, a tool's `stdout`/`stderr`/`exit_code`) sitting right
    next to the current pass's `meta.error`.
  - The effect names `value`, `meta`, `input`, `prime` and `runtime` are now
    reserved, alongside the existing `iter_<N>` pattern — in the compiler and
    the schema's name pattern. Each collides with a structural slot the
    runtime itself writes onto a node (`value`, `meta`) or merges into context
    (`input`, `prime`, `runtime`); naming an effect one of these used to
    silently lose its output or shadow a namespace for everything nested
    under it. `cof check` now rejects them, naming the reserved word.
- **Authoring mistakes no longer pass validation silently (#261).** A key
  written twice in one YAML mapping is an error naming both lines, in every
  document the runtime loads (files, library refs, `use` children). A key an
  effect or the top level does not know is reported: an error when it is a
  near miss of a known key (`whlie`, `max_iteration`, `adapter` on a prompt),
  a warning otherwise. A loop must set exactly one of `each` / `while`. A
  malformed Mustache template is a `cof check` error, and at run time a
  template that fails to render fails its effect under `on_error` instead of
  sending the raw text. `cof run` applies the same structural check as
  `cof check` before its first effect, and a `use` effect checks a `path:` /
  `ref:` child when it loads it. `cof check` also warns when YAML turned a
  tool's `params.args` entry into a number, boolean or null.
- **A templated `false` boolean param no longer coerces to `true`.** Mustache
  renders a templated `false` as the literal string `"False"`, and Python's
  `bool("False")` is `True` — every plugin site that coerced a boolean param
  with bare `bool(params.get(...))` silently inverted a templated-false
  value. `env_vars`'s `include_secrets` was the most sensitive instance:
  `include_secrets: "{{input.reveal}}"` with `reveal=false` revealed secrets
  anyway. A shared, string-aware `_as_bool()` (`plugins/base.py`) now backs
  every one of these sites — `env_vars`, `email_smtp`, `shell`/`_subprocess`'s
  `allow_nonzero`, `csv`, `gzip`, `xml`, `gpg`, `diff_patch` and others —
  treating `"false"`/`"False"`/`"0"`/`"no"`/`""` as `False`.
- **Adapter plumbing: per-adapter timeouts, litellm's `timeout`, and dead `api_key`/`*_BASE_URL` config advice.** A prompt's per-attempt timeout now resolves `runtime.adapters.<name>.timeout_seconds` for the adapter that attempt actually dispatches to — a `provider:`/`provider_fallbacks` entry sending an attempt to a non-default adapter now honours that adapter's own configured timeout instead of silently running with the run default's. `runtime.adapters.litellm.timeout` is a deprecated (warning-logging) alias of `timeout_seconds`, the spelling every other adapter uses. The OpenAI/Anthropic "set `runtime.adapters.<name>.api_key` in your config" hint is removed — no adapter builder ever read it, and environment variables stay the one documented path for a key. The self-hosted adapters' docstrings no longer claim a `*_BASE_URL` env var (`VLLM_BASE_URL`, `LLAMACPP_BASE_URL`, `LMSTUDIO_BASE_URL`, `TGI_BASE_URL`) that was never read; `runtime.adapters.<name>.base_url` in config.json is the one documented path.
- **Classified retries with backoff and `Retry-After`.** A prompt's `retries` now retries a dispatch failure only when it classifies as retryable — HTTP 429/408/5xx, a timeout, or a dropped connection (curl exit 6/7/28/35/52/56) — and fails the attempt loop immediately on anything else (400/401/403/404/422, a missing key) rather than spending the rest of `max_attempts` on something that cannot succeed. Adapters that classify their own failure (every curl-based one, litellm) carry that classification directly; one that raises a plain exception around a stdlib cause (cyberdiner's `urllib` errors, watsonx's IAM token exchange) still classifies correctly by walking that cause for an HTTP status, a timeout or a dropped connection — only a failure with no such cause is treated as not retryable. The wait between retries is exponential backoff with full jitter starting from `backoff_ms`, capped at 60s, overridden outright by a provider's own `Retry-After` header when the failing adapter can supply one (litellm can; curl-based adapters can't yet — `--fail-with-body` hides the HTTP status from the exit code, so it's read from curl's own stderr line instead). The default (`retries` unset) is still zero retries.
- **Token accounting for every attempt.** `meta.fallback_attempts` entries now carry their own `tokens_sent`/`tokens_received` (and, for a reply that came back but couldn't be used, a size-capped `raw_reply`), and each node gets new `meta.tokens_sent_total`/`meta.tokens_received_total` fields summing every attempt — failed, retried, and fallen-back-from — across the whole dispatch, not just the winning one; both are reset (not just left over from a prior pass) on every dispatch. `meta.tokens_sent`/`meta.tokens_received` keep their existing meaning (the winning attempt only). Model-mode `if`/`while` conditions, which bypass `PromptRuntime` entirely, now record their own `tokens_sent`/`tokens_received` on `meta` too; a `while` that checks its condition more than once also gets `tokens_sent_total`/`tokens_received_total` summing every check, not just the last.
- **`cof doctor` now reports the same effective adapter/model `cof run` would actually use.** `doctor_cmd` resolved config via the bare `load_config()`, which never applies `SANE_DEFAULTS`, so a fresh install saw "Effective adapter: None (source: default)" while `cof run` on the same install actually dispatched to `ollama`/`llama3.1:8b`. `doctor` now uses `resolve_config()` like every other command.
- **`cof run --last` now restores `--profile-from-state`** instead of silently dropping it; it was the one override the stash never saved.
- **The TUI's Runs-view replay merges inline `-e` overrides exactly as `cof run` does**, via the same shared `apply_inline_overrides`, instead of a separate implementation that landed an override at the root of an already-namespaced `--state` snapshot — silently unreachable from `{{input.<key>}}`. Replay also now restores the stashed `scoring`/`routing`/`decompose` overrides.
- **`cof run-library` gained flag parity with `cof run`**: `--skip-preflight`, `--profile`, `--scoring`/`--routing`/`--decompose`, `--explain-routing`, and a successful run now stashes for `cof run --last` (as an untrusted document, like any other library asset). `--tail` is also exempt from the auto-`--json` pipe detection now, so `cof run-library <asset> --tail | cat` works the way its own help text ("Ideal for piping") already claimed.
- **MCP/SDK `validate_orchestration` now uses resolved config.** MCP's `validate_orchestration` tool resolves the same config `run_orchestration` uses, and the public SDK's `validate_orchestration()` gained a `config` parameter, so a document can no longer validate "ok" through MCP/SDK and then fail an allowlist/preflight check that a real run would have caught.
- **An injected adapter (every MCP run, and any SDK call using `adapter=`) now skips only the adapter-reachability check in preflight**, not tool and library-ref preflight too — a broken tool config or bad library ref is caught before any effect runs, the same as the CLI path.
- **`cof setup --json` emits parseable JSON only**; the Rich banner no longer prints unconditionally before the `--json` branch checks the flag.
- **`cof list --help`'s `--category` text now names the real curation categories** (`agents, learn, patterns, recipes, utilities`), generated from the bundled curation index instead of five examples that matched none of them.
- **REST's trigger endpoint returns 400, not 500, for a caller-supplied `orchestration_path` that doesn't resolve** — the same class of error as a missing field, instead of a generic run-failure 500.
- **The SDK's `run_orchestration(out_path=...)` and `run_shared_orchestration(out_path=...)` now write the state file**, matching `cof run --out`; `run()` itself only resolves the path, so embedded callers previously saw `out_path` silently do nothing.
- **MCP's `validate_orchestration` no longer rejects documents that MCP itself runs fine.** Every MCP run injects its own `HostClaudeAdapter` regardless of a document's top-level `adapter:`, and preflight already skipped that adapter's own reachability check for a real run — `validate_orchestration` now does the same (`skip_adapter_check=True`), so `adapter: ollama`/`adapter: openai`/`adapter: cyberdiner` documents that run fine no longer fail validation on a dependency MCP never actually needs. A prompt effect's own `provider:` override is still checked either way, since that one really is built and called at run time.
- **`cof run-library --profile` now writes the profile's `out:`** the same way `cof run` does (`result.out_path`, cli > profile > default) — it previously wrote only an explicit `--out`, so a profile that set `out:` and no `--out` flag silently wrote nothing.
- **`cof run --last` now reapplies a replayed run-library run's `--service-profile`.** The stash previously recorded only `config` and the resolved asset file, so replaying a run that used a service profile silently lost its adapter/model/runtime/plugin overrides; the profile name is now stashed too and reapplied before the replay runs.
- **The TUI's Runs-view replay now restores a stashed `--profile-from-state`**, rebuilding the same `runtime.effective_settings.profile` record `cof run --last` does, instead of silently dropping the profile on replay.
- **Postgres persistence no longer hides its own install hint.** `PostgresStatePersistence.load_latest_state`/`save_run_snapshot` imported `psycopg.sql` ahead of their `try`/`except`, so a missing `psycopg` install raised a raw `ModuleNotFoundError` instead of `_connect`'s actionable "psycopg is required... pip install psycopg[binary]" message. Found while adding execution-path test coverage for the module (was 41%, now 100%) via a mock `psycopg`, plus a real-database counterpart gated behind `CIRCUITRY_POSTGRES_TEST_DSN` and a new `postgres-integration` CI job.
- **`docs/stability.md` matches the actual public API.** `RunResult` and `CircuitryConfig` are now exported from top-level `circuitry` (lazily, via the existing `__getattr__` mechanism), `circuitry.adapters`'s and `circuitry.plugins`'s documented export lists match `__init__.py`, the "Adapter SDK versions" section now describes the real curl-based transport (and the optional `litellm` dependency) instead of SDKs most adapters never import, and the stale adapter/tool/persistence counts in `docs/threat-model.md` and the orchestration schema's `adapter` field description are refreshed. The unused `ollama` dependency and the dead `SUPPORTED_ADAPTERS` constant are removed.
- **The reflector's built-in planning prime no longer teaches the deprecated `use.orchestration:` field.** `core/primes.py`'s OUTPUT SHAPE example and HARD RULES text now show `use: ref:`, matching the guidebook's recommendation.
- **`docs/runtime-plugins.md` documents every bundled runtime plugin**, not just `surrealdb`: dependency/extra, config keys and env vars, and what each one records, grouped by family (zero-dependency, SQL, document/KV/object-storage, pub/sub, observability).
- **A `flow: tree` each-loop no longer deep-copies the whole run context per
  item.** Each parallel iteration used to get a full `deepcopy(ctx)`, kept
  for the loop's whole duration — quadratic in time and memory for a large
  collection or a large run state. It now gets a cheap shallow overlay, the
  same shape the `chain` path already builds; body effects already write
  only into their own isolated per-iteration store, so a shared nested dict
  is read, never mutated in place.
- **`cof --help`/`cof check` no longer pay for the whole runtime stack just
  to start.** `circuitry`/`circuitry.core`'s package-level re-exports, and
  `cli.app`'s own top-level `runtime_shim`/`tui.wizard_host` imports, pulled
  in `core.compiler` (and its CEL grammar parser, `celpy`/`lark`) and every
  adapter SDK before any command ran. These are now resolved lazily, on
  first use. `cof --help` dropped from ~0.36s real / ~0.31s user to ~0.16s
  real / ~0.13s user (10-run average); `cof check` is unchanged (~0.34s —
  it legitimately compiles the document).
- Dropped the `typer[all]` extra from `pyproject.toml` — it no longer exists
  upstream (`rich`/`shellingham` are typer's own direct dependencies now)
  and raised a "does not provide extra 'all'" warning on every install.
- `learn/hello.yml`'s header comment named a nonexistent invocation path
  (`cof run orchestrations/hello.yml`) instead of the real `cof run
  learn/hello`.
- A tree loop's `on_error: fail` now raises the lowest-index failure
  deterministically, naming the iteration, instead of whichever pass
  happened to finish first with no index at all.
- Corrected the docs/schema for a tree loop's unset `max_concurrency`: it
  is `ThreadPoolExecutor`'s own `min(32, cpu_count + 4)`, not "every
  iteration at once" as documented — unlike a `dynamic` tree's fixed,
  author-declared effect list, `each.in` has no default bound on collection
  size, so a genuinely unbounded default would size the thread pool to
  caller-controlled input.
- An error inside an unnamed loop's or unnamed conditional's body named the
  Python class `LoopDefinition[N]`/`ConditionalDefinition[N]` instead of the
  failing effect's own name.
- `cof score`'s `score_orchestration`/`_walk` (both listed in
  `cli.score.__all__` as public entry points) raised `NameError` when called
  before `cof score` itself had run in the same process — the lazy-loaded
  compiler-chain names they use were only bound inside `score_cmd`.
- `CIRCUITRY_CONFIG` now replaces global/project config resolution instead
  of layering over the global config, matching both the documented
  behavior and `find_config_path`'s own resolution order. As a result, a
  missing or malformed `CIRCUITRY_CONFIG` file is now a hard error (like
  `--config` already was) rather than being silently skipped with a log
  warning.
- `python scripts/build-changelog.py --check` now rejects a changelog
  fragment with a missing or non-numeric `<issue-or-pr>` identifier (e.g.
  `.changed.md`, `some-pr.changed.md`) instead of silently treating it as
  "not a fragment."
- `--live-state`'s temp file now uses `tempfile.mkstemp` (random name,
  `O_CREAT|O_EXCL`) instead of a predictable `<name>.tmp` sibling, closing
  a local symlink-preset window on the first write. A side effect: the file
  is now created mode `0600` (umask-independent) instead of following the
  process umask (usually `0644`), so another local user can no longer read
  it by default.
- MCP `RunManager` now bounds its retention: a cap on concurrent
  non-terminal runs, and eviction of the oldest *terminal* run (never a
  live one) once total retention would exceed its cap. Previously every
  run — and its worker thread — was kept forever.
- REST `x-request-id` is now length-capped and charset-restricted before
  being echoed in the response header or persisted in run state; an
  out-of-shape value gets a fresh UUID instead.
- **OpenTelemetry spans now carry real effect timings and real nesting.**
  The `opentelemetry` runtime plugin used to open and close each effect's
  span inside the same `on_effect_complete` call, so every span reported
  zero duration and none were parented under the run span (or under each
  other) — every effect showed up as its own disconnected trace. Spans now
  open on `on_effect_start` and close on `on_effect_complete` using the
  effect's own `meta.created_at`/`completed_at` timestamps, and nest along
  the orchestration's own structure: a loop's, `use`'s, or dynamic's span is
  the parent of every effect its body runs.
- **A decode/schema failure now falls back to the next provider before a retry is counted.** An unreadable boolean/number reply or JSON that fails its `schema` is treated as a failed attempt in the `provider_fallbacks` chain: it's recorded in `meta.fallback_attempts` (with a size-capped `raw_reply` and a `decode_failed`/`schema_invalid` status) and the next provider is tried before the prompt's `retries` budget is spent — a small local model that keeps answering "maybe" to a yes/no prompt now reaches a configured fallback instead of exhausting its retries on itself. With no `provider_fallbacks` configured, behaviour is unchanged.
- **A `flow: tree` dynamic's own `meta.error` now names the failing child's path**, the same way `flow: chain` already does (`context.search: …` instead of a bare `json: parse failed: …`). Both flows now give the same breadcrumb into which child failed.
- **A loop's `on_error` now also governs the too-long-collection bounds
  check.** An `each` loop whose collection is longer than `max_iterations`
  (with no `each.truncate: true`) used to raise unconditionally, stopping the
  whole run even under `on_error: continue`/`break` — unlike the sibling
  `collection_unresolved` case (an unresolvable `each.in`), which already
  degraded gracefully. `break`/`continue` now record the bound violation on
  the loop's `termination.reason`/`meta.error` (or, for an unnamed loop that
  has neither, a logged warning) and let the run continue; `on_error: fail`
  (the default) still raises.
- **A `while` loop no longer evaluates its condition before a pass that `min_iterations` already forces.** Previously the condition ran and its answer was discarded on every forced pass — a `mode: cel` condition reading state only the body itself sets logged an "unset state path" warning on every forced pass, and a `mode: model` condition made (and threw away) a model call. Forced passes now run without consulting the condition at all; pass counts are unchanged.
- **`--live-state` now shows a chain loop's passes while it runs.** A chain
  (sequential) loop used to publish nothing of its own node until the whole
  loop finished, then every pass at once — a long chain loop (a retry loop,
  an `each` over shots) looked stalled to anyone watching the mirror. It now
  publishes after every completed pass, the same path `flow: tree` has used
  since #291.
- **`cof check` now catches an `interface.inputs` default that doesn't match
  its declared `type`.** `count: {type: integer, default: "three"}` printed
  `Valid` and then failed inside the first effect that read it; `cof check`
  now names the input, the type and the value — the same rule a
  caller-supplied value is checked against, but without its string
  coercion, since a YAML/JSON default is already a typed value: a quoted
  numeral default (`default: "3"` for an `integer` input) gets a hint to
  remove the quotes rather than being silently accepted. `integer` is a new
  recognized `interface.inputs` type alongside `string`, `number`,
  `boolean`, `array` and `object` — it wasn't checked at all before, so a
  declared-`integer` default could be any value a caller could never
  actually produce. At run time, a default now goes through the exact same
  `type` check a supplied value does, so the mismatch fails at the start of
  the run instead of wherever the bad value happens to land. A declared
  `type` that isn't one of those six is now a `cof check` error too, naming
  the input and the allowed types — it used to be silently unchecked, with
  or without a `default`.
- **`run_orchestration(..., validate_only=True)` now actually validates.**
  It previously returned `ok=True` before the structural check or compile
  ever ran, so an API caller asking "is this valid?" was told yes for a
  document `cof check` rejects. `validate_only=True` now runs the same
  checks `cof check`/`validate_orchestration` run by default — structural
  check, compile, preflight — and only then stops, before building the
  adapter or dispatching any effect; `RunResult.ok` is `False` for any
  document those checks reject, with the same errors. The CLI (`cof run`)
  always passed `validate_only=False`, so this only affects API/SDK/MCP
  callers that pass `validate_only=True` directly.
- **A `.json` orchestration now rejects a repeated key.** `#294` closed this
  gap for YAML; a `.json` document — a file, a library ref, or a `use` child
  loaded by `path:` — still parsed with plain `json.loads`, which silently
  keeps the last of two identical keys. `.json` documents now load through
  a duplicate-key-checking parser that names the key and its path (e.g.
  `effects[0].params`), the same place a YAML document would name the line.
- **`termination.detail` is now written on the each-loop bounds-check error
  path too.** An `each` loop whose collection outgrows `max_iterations`
  under `on_error: break`/`continue` used to record `termination: {reason:
  error}` with no `detail`, only `meta.error` — unlike every other `error`
  termination, which carries both. CEL reading
  `state.prime.<loop>.value.termination.detail` now sees the same shape
  regardless of which path produced the error.
- **`labels` on `if` and `loop` effects are no longer silently dropped.**
  The schema has accepted a `labels` object on `ConditionalEffect` and
  `LoopEffect` for a while, and `cof check` passed it, but only `dynamic`
  (#305) actually recorded it. `if` and `loop` now record `labels` on their
  own `meta.labels` the same way, for a named effect of either type.
- **`environment: prod` in config now actually controls `store_raw`.**
  `resolve_environment()` (used by the SQL persistence runtime plugins and
  `surrealdb`/`clickhouse` to pick `store_raw`'s default) previously read
  only the `CIRCUITRY_ENV`/`CIRCUITRY_ENVIRONMENT` env vars; it now also
  consults `CircuitryConfig.environment` (threaded through as
  `PluginContext.environment`), with the env vars still winning per the
  documented cascade. Tool effects now populate `meta.raw` from
  `ToolResult.raw` (redacted, size-capped — see #262), so the `store_raw`
  switch and the SQL/`surrealdb` `raw` column it gates have something real
  to carry; previously `store_raw` gated a field nothing ever wrote.
- **`run_curl()` works on Windows again.** Windows' `Popen` rejects a
  non-empty `pass_fds` and has no `/dev/fd`, so any header-carrying call
  (effectively every LLM adapter) raised `RuntimeError` there since #311.
  Windows now writes the curl config to a file in the per-user temp
  directory (`%TEMP%`, private to the user by default ACL) and removes it in
  a `finally`; POSIX keeps the inherited-pipe-fd path, never a temp file.
- **A trusted document's `runtime:` block merges into host config key by
  key.** `runtime.plugins.<name>` and `runtime.adapters.<name>` used to
  replace the host's whole value for that top-level key, so a document
  setting `runtime.plugins.sqlite.*` silently dropped every other host
  `runtime.plugins.*` setting, and a document setting one adapter's
  `timeout_seconds` dropped every other adapter's config. Both now merge one
  level deeper, so a document only overrides the keys it writes.
- **`flow: tree` dynamics no longer deep-copy the whole run context.** A
  `flow: tree` dynamic's children now get a cheap shallow overlay of the run
  context instead of a `deepcopy(ctx)`, the same change #309 made for tree
  `each` loops — cost no longer scales with the size of the run state, which
  matters most for a tree dynamic that runs once per pass of an enclosing
  loop. The "snapshot from dynamic start, not sibling writes" guarantee is
  unchanged: every write still lands in a branch's own isolated store, never
  in the shared context.
- **The package now ships `py.typed`.** `circuitry` declared the `Typing :: Typed` classifier but shipped no marker file, so type checkers treated the public API as untyped (`Any`) for anyone who imported it. `src/circuitry/py.typed` is now included in `package-data` and ships in the wheel.
- **A missing or malformed `CIRCUITRY_CONFIG` now names the variable.** Since the env var is an explicit config source like `--config` (#321), a bad path or file used to error with only the path, e.g. `Error: Config file not found: /tmp/x/config.json` — indistinguishable from a bad `--config` flag. It now reads `Error: CIRCUITRY_CONFIG points to /tmp/x/config.json, which does not exist; unset it or fix the path` (and the same for a malformed file), across `cof run`, `cof check`, `cof doctor`, every other config-reading subcommand, and the TUI's Doctor/Settings views. `--config`'s own wording is unchanged.
- **SIGTERM now saves state like Ctrl-C.** `cof run`/`run-library`, killed by
  SIGTERM (`kill <pid>`, a process manager, a system shutdown), now take the
  same resumable cleanup path Ctrl-C/SIGINT already did: `finally:` runs
  best-effort, `--out`/`runtime.persistence` (if configured) are written
  before the process exits — `cof run` also writes its `--last` stash, as it
  already did for a Ctrl-C or a plain failure (`run-library`'s stash is
  success-only, unchanged by this fix) — and the CLI exits `143` (previously
  it exited with no bookkeeping at all, so a killed run could never be
  resumed). The handler installs only around `cof run`/`run-library`
  themselves, on the CLI's own main thread, and restores the previous
  SIGTERM handling when the run ends — an embedder (the SDK, the MCP
  server, the REST host) driving a run from its own process/thread keeps
  full control of its own signals (#338).
- **The `.env` `cof setup` writes is now loaded.** Every host entry point (the `cof` CLI, the TUI, the MCP server, the REST trigger service) loads `~/.config/circuitry/.env` at startup, before config resolution, so an API key entered during `cof setup` actually reaches the adapter — previously nothing ever read the file despite `python-dotenv` being a declared dependency. A real environment variable always wins over the file. Only that one private file is ever loaded, never a `.env` in the working directory or a document's directory, and never automatically by the SDK (`circuitry.api`), which leaves environment ownership to the embedding program. A file not owned by the current user, or writable by group or others, is refused with a warning (`chmod 600 <path>`); a merely group/world-*readable* file still loads, with the same warning `cof doctor` already printed for that case. `cof doctor` now also reports whether the file was loaded and the variable *names* it supplied or skipped — never a value.
- **Ctrl-C/SIGTERM now stop a parallel step promptly.** A `flow: tree` `dynamic`/parallel `loop` submitted its branches to a `ThreadPoolExecutor`; leaving the `with` block waited for every submitted branch to finish, so every queued branch still ran to completion (then its result was discarded) and a running branch's subprocess kept going until it finished on its own — stopping could take as long as finishing would have. On the first SIGINT/SIGTERM, a branch not yet started is never started (`executor.shutdown(cancel_futures=True)`), and a running branch's child process is killed via its whole process group, not just its own pid — covering every `shell`/binary-wrapping tool plugin and every curl-backed HTTP call (every model adapter's own prompt, `web_search`, `weather`, `ffmpeg`, `gpg`, `pdf_render`, `diff_patch`, ComfyUI). A retry backoff, a concurrency-slot wait, a worker-thread branch's own next body effect, and a branch whose own failure was absorbed by `on_error: continue`/`skip` now all observe cancellation too, since a signal only ever interrupts the main thread directly. `finally:` still runs in full — including a nested container inside it — even though the run it is cleaning up from was already cancelled; a cancelled parallel step is still never merged into its parent, and a second SIGINT/SIGTERM while that cleanup is still running ends the process at once with the same exit code and no traceback, instead of escaping as an uncaught exception.
- **A terminal hangup (SIGHUP) during `cof run`/`run-library` now cleans up exactly like SIGTERM**, instead of killing `cof` with no cleanup at all while its tracked child processes (each its own process group since the parallel-step fix above) kept running as orphans. The first SIGHUP kills every tracked child at once, skips queued branches, still runs `finally:`, records a non-empty `meta.error` on an interrupted named `dynamic` so `--resume` reruns it, and exits `129`; a second SIGINT/SIGTERM during that cleanup still ends the process at once. A second SIGHUP never takes that path: some shells deliver SIGHUP to a foreground job twice in quick succession rather than once, and once a run is already stopping (from any signal), every further hangup is ignored outright instead of racing the first one's own cleanup to that immediate exit — including for the rest of the process after `cof` stops watching for signals at all, so a late hangup can no longer kill it before `--out`/the `--last` stash finish writing. SIGHUP already ignored on entry (e.g. launched under `nohup`) is left exactly as found, on the way in and on the way out. A write to stdout/stderr failing because the terminal is gone (or a reader closed its end of a pipe) can no longer interrupt a container's own `finally:`, skip the `--out` write, or corrupt the process's own exit code — a write failing for any other reason (a full disk, a non-blocking pipe's transient `EAGAIN`) still raises as before.
- **`python_eval`'s sandboxed child now stops at once on cancellation** instead of a cancelled run waiting for it to finish or hit its own timeout (default 300s). Its forked `multiprocessing` child is now registered with the same run-wide cancellation token the rest of this fix uses, which kills it by its own pid the moment Ctrl-C/SIGTERM/SIGHUP is requested — never by process group, since it shares `cof`'s own rather than getting one of its own. The child also leaves a signal it inherited already ignored (SIGHUP under `nohup`) ignored, rather than resetting it to default and letting a hangup kill the child a cancelled run was never meant to stop. Results, timeout, and memory-limit behaviour are unchanged.
- **Ctrl-C, SIGTERM or SIGHUP could be ignored until a running tree-flow branch, parallel-loop pass, or retry backoff finished on its own, instead of stopping it promptly.** POSIX can deliver a signal to any thread that doesn't block it, not necessarily the main thread, but CPython only ever runs the registered handler on the main thread — so any single, unbounded blocking wait on the main thread (or a tree-flow worker thread) deferred that handler until the wait returned on its own, however long that took. `core.dynamic`/`core.loop`'s own branch-completion wait, their post-cancellation wait for an already-killed branch to actually stop, retry backoff, `run_tracked`'s subprocess wait, `python_eval`'s sandboxed-child wait, and `adapters.cyberdiner`'s concurrency-slot wait are now all polled in short slices instead, so a pending signal is noticed within a fraction of a second regardless of which thread it reached, while each step's own timeout is kept exactly. A step a cancellation genuinely cannot reach — an in-flight `mcp` call, the `service` tool's own subprocess calls, or any plain Python-level step — still finishes on its own first, and the run stops once it does, before its own next step starts; a second signal still ends the process at once no matter which thread it lands on. A killed shell step whose own command forks a further child at the exact instant of that kill (a shell running more than one command can do this even for a plain sequential pipeline) is now caught by a repeated kill within a fraction of a second, rather than surviving it and running on past the point the run reports itself cancelled.
- **A Mustache tag no longer renders a Python method.** Inside a section
  whose value is a string (or any other Python object), a tag whose name
  matched one of that value's attributes or methods — `{{#title}}{{title}}{{/title}}`
  over `title: "Intro"` reaching `str.title`, or `{{d.isoformat}}` on a date
  reaching `date.isoformat` — used to render Python's description of that
  bound method (a nondeterministic memory address) instead of falling
  through to the next scope, the way any other missing key does. The
  attribute fallback now resolves only a `date`/`datetime` value's own
  `year`, `month`, `day`, `hour`, `minute`, `second`, `microsecond` fields;
  every other attribute — a method, `int`/`float`'s own `real`/`imag`/
  `numerator`/`denominator`, `tzinfo`/`fold`/`min`/`max`/`resolution`, any
  dunder — is now a miss and falls through, like any other missing key.
  electricity's template engine already had no `getattr` fallback at all
  and so already followed this rule for method names; it now also resolves
  the same named date/datetime fields `cof` does, and its CEL `if`/`while`
  condition evaluation — which never followed attributes at all — is
  unchanged, closing that documented divergence between the two engines.
- **A merge key inside a merged YAML mapping no longer raises a false
  duplicate-key error.** `load_yaml`'s duplicate-key check could see two
  copies of a key when a mapping that itself used `<<:` was merged into a
  shallower mapping constructed first — the shallower mapping's own merge
  expansion mutated the shared mapping's keys in place before its own
  duplicate-key check ever ran. The check now always runs against each
  mapping's own, unflattened keys, so an overriding `<<:` several layers
  deep loads the same as `yaml.safe_load`.
- **The `agent` tool keeps `meta.raw` when a turn fails.** A turn that times out or
  the CLI fails after the session already has an id (a `session` param, or an
  earlier successful turn in the same effect) or a transcript exists now ends
  the effect as an ordinary tool failure (`ok: false`, so `on_error` and
  retries behave exactly as before) whose `meta.raw` still carries the same
  keys a success has — `session_id` for a later effect's `session` param,
  `transcript` to inspect — plus `timed_out: true` on a timeout. `meta.error`'s
  text is unchanged. Previously that context only reached the failure message
  as prose; a turn that fails before either exists still raises, as before.
- **Cancellation flag set from the signal itself.** `cof run`/`run-library` now set a cancelled run's flag (and kill every tracked process) directly off a SIGINT/SIGTERM/SIGHUP, from a dedicated watcher thread, rather than waiting for the signal's own Python-level handler to run on the main thread — closing a rare race under heavy load where a tree-flow branch's next step could start just after cancellation before that handler got a chance to run.
- **`runtime.last_run.document_hash` now uses the same algorithm as the
  capability-consent digest.** `cof run` stamped `document_hash` with its
  own walk over a document's referenced prompt files — concatenating each
  file's bytes directly, with no path label or length between them — so
  moving bytes from the end of one `{file: ...}` prompt source to the
  start of the next left the hash unchanged even though the composed
  prompt text changed. `cof trust`/the consent gate/`use`'s own digest
  already fixed that (tagging each file with its relative path and byte
  length, #398) but `cof run --resume`'s change check kept the old,
  blind-spot algorithm. `document_hash` is now
  `core.prompt_compose.document_content_digest` — the one digest every
  surface uses, computed with the same confinement root the run itself
  resolves for `{file: ...}` references — so it equals the consent digest
  for the same document, and no longer depends on where the project
  containing a `../`-referenced prompt file happens to sit on disk. A
  saved state recorded by a release before this
  one still resumes without `--force`: `--resume` also accepts a stored
  hash matching the old algorithm, kept as a private, explicitly
  temporary compatibility fallback — with that old algorithm's own
  blind spot still intact: bytes moved between two referenced prompt
  files go unnoticed.
- **Repeated group kill now stops once the process group is confirmed gone.** A cancelled run's repeated `killpg` on a shell step's process group now stops once the kernel confirms that group is empty, instead of continuing for as long as something outside it still holds the step's own pipe open — closing a narrow window where the freed process-group id could otherwise be reused.
- **A named loop's live token sum no longer double-counts its final pass.** `core.dynamic._sum_tokens` (the `dynamic` tree's running token display, and anywhere else that sums a subtree) walked a named loop's `last` alias into its final completed pass a second time — the same dict as that pass's own `iter_<N>` node, not a copy — so a loop of N passes summed to (N+1)× one pass's tokens. It now skips `last` and counts each pass once.
- **electricity:** a tool/`use` param whose YAML/JSON key isn't a string (`yes:`, `1:`) now
  compiles to its own distinct entry instead of being stringified and possibly colliding with
  another key; `--dump-ir`'s `params`/`inputs` shape and non-string-key stringification now match
  `cof run`'s own `json.dumps` rule (`"true"`, not `"True"`), and `--dump-ir` no longer fails
  outright on a `null`/non-finite-float param key (a bytes key still fails, matching `cof run`'s
  own `json.dumps` `TypeError` for one).
- **osi's plan join.** An unnamed `if`/loop registered its own
  parent-duplicate path as an earlier chain sibling, and its branch's own
  children started from an empty earlier-siblings list instead of the
  enclosing chain's — both threw off the "every earlier sibling is
  complete" status heuristic for anything near one. An unnamed `if` with
  an `else` threaded the `then` branch's own new paths into the `else`
  branch's walk (and vice versa), so an absent sibling on the untaken side
  could never resolve to anything but a "likely running" guess, blocking
  both that branch and every chain sibling after the `if` from ever
  reaching one themselves; an absent sibling on the untaken side of an
  `if`/`else` now resolves once any path on the taken side is observed. A
  leaf with no distinguishing `meta` field (`use`, `yield`) showed the
  generic kind `effect` in both `--log` and the status table, even with a
  compiled plan available, instead of its own kind from the plan (part of
  #433). The run status (the TUI header, the plain `--log` summary, and
  `osi watch`) ignored the engine's exit code: a run the user cancelled
  (a confirmed `q`, a Ctrl-C cancel, or a forwarded SIGINT/SIGTERM/SIGHUP)
  ended with `prime.meta.error` set to `"Interrupted (...)"` and read
  **failed** instead of **cancelled**, and an invalid document (exiting 1
  before execution, with no state file at all) read **aborted** instead
  of **failed**. One status function, shared by all three surfaces, now
  follows DESIGN.md §2.1 rule 7 exactly.
- **electricity:** the preview JSON reader's decode-error text (surfaced through the `json` tool's
  `json: parse failed: ...`/`json: extract input is a string but not valid JSON: ...` wrapping, and
  the `electricity` CLI's own config-file error) now reads exactly like CPython's own
  `json.JSONDecodeError`, including the `line N column M` part, not just the same character offset.
- **`--events`: an unnamed `flow: tree` loop's `dispatch` no longer has a
  literal `None` in its `path`, and a `dispatch`/`branch_settled` nested
  inside a tree branch no longer has a path relative to that branch.**
  `Store.fire_concurrent_dispatch` passed an unnamed loop's
  `self.defn.name` (`None`) straight into `effect_path`, whose f-string
  stringified it, landing a path like `prime.None` that named no real
  node — any consumer (oscilloscope included) saw a node that didn't
  exist. Since an unnamed tree loop's passes already run directly in the
  enclosing container (it is transparent, with no node of its own), its
  `dispatch` now carries that container's own path instead — the same
  path every other event it fires already uses; `fire_branch_settled`
  gets the same fallback, used by MCP's `RunManager`. Separately,
  `Store.parallel_branches` reset a tree branch's own path prefix to
  `""` for `start`/`end` nesting but passed `concurrent_dispatch`/
  `branch_settled` straight through unprefixed, so a loop (named or not)
  dispatching from inside another tree loop's branch reported a path
  relative to that branch (`iter_0.inner`) instead of the absolute path
  its own `start`/`end` already use (`prime.outer.iter_0.inner`) — both
  hooks are now wrapped under that prefix the same way. `electricity`
  reproduced the old unnamed-loop behaviour on purpose (#466) and now
  matches; it already composed nested dispatch paths absolutely, so
  nothing needed changing there for the nested case.
- **`cof` no longer crashes on a `.env` entry it can't set.** A private
  `.env` entry with an empty key, a key containing `=` or a NUL byte (a
  single-quoted key can hold one, e.g. `'A=B'=...`), or a NUL byte in its
  value used to raise an uncaught `ValueError` at startup from every host
  entry point (the CLI, the TUI, the MCP server, the REST trigger service),
  with no indication of which line was at fault. Such an entry is now
  skipped with one warning naming only the key (never the value), and the
  rest of the file still loads; `cof doctor` lists skipped-as-invalid names
  alongside the ones it already reports as supplied or already set.
  Electricity's own port of this loader prints the identical warning line.
- **A `use` child's own `flow: tree` loop or tree `dynamic` now reports its
  `dispatch` event (and MCP's `branch_settled`) at the same absolute path
  its `start`/`end` events use.** It previously carried the child store's
  own unnamespaced `prime.<loop>` path instead — colliding with a parent loop of the same
  name, and leaving an observer that keys dispatch information by path (such
  as `oscilloscope`) unable to attach a child loop's branch counts to its
  node.
- **An unquoted YAML 1.1 date or `!!binary` reaching run state no longer
  crashes `cof run --out`.** A reflector's own parsed plan, a tool's
  `meta.params_rendered`, a `use` effect's literal inputs, and an
  `interface.inputs` default with no declared `type:` (including one nested
  inside an `object`/`array` default) can all carry a
  `datetime.date`/`datetime.datetime`/`bytes` value JSON can't encode on its
  own; `--out`, `--print`, `--live-state`, and the saved state `--resume`
  reads (including every `sqlite`/`postgres`/`mongodb`/`jsonl-file`
  persistence backend) now write it as its string form instead of raising
  `TypeError: Object of type date is not JSON serializable`. electricity
  matches this byte for byte, and now exits nonzero with a clear error on
  stderr if a state still can't be serialized for any other reason, instead
  of writing a `{"error": ...}` placeholder and exiting `0` — on `--out`
  and on the non-TTY stdout summary alike.
- **Ollama/CyberDiner/ComfyUI/SurrealDB preflight no longer leak credentials in `host:{url}` text.** A `base_url`/`expo_url`/`url` carrying `user:pass@` or a credential-like query parameter (`?api_key=...`) is now masked before it reaches a preflight `missing` entry, `cof doctor`, or anything else that prints that text — matching electricity's own Ollama `check()`. A non-string `base_url`/`expo_url` (a misconfigured `runtime.adapters.<name>.base_url: 5`) now reports that same masked text instead of crashing the check.
- **`cof check`/`cof run` with a configured allowlist.** An orchestration
  with an inline `use` child holding a calendar-invalid date (`when:
  2024-02-30`) no longer fails with a bare, mislocated `day is out of
  range for month` the moment `enabled_tools`/`enabled_adapters` is
  configured — the pre-run scan that walks `use` children for the
  allowlist check now skips an unparsable inline child the same way it
  already skipped one with a YAML syntax error, instead of crashing. The
  child's own invalid date still fails the run, located and worded the
  normal way, once it actually executes.
- **A first Ctrl-C/SIGTERM/SIGHUP landing at exactly the wrong instant during a tree-flow `dynamic`/parallel `loop`'s own branch bookkeeping could deadlock the run instead of cancelling it.** A handful of `concurrent.futures` calls on the main thread (registering a branch's completion callback, cancelling one not yet started, growing the worker pool) briefly hold a `Future`/executor lock that is itself a pure-Python `threading.Condition` — a signal's handler raising at the exact point that lock was about to be released could leave it held forever, wedging the worker thread that needed it next and hanging the run rather than stopping it. The handler now defers a first signal's exception during those few calls instead, letting the lock release normally and raising it immediately afterward — the token's flag is still set and every tracked process still killed at once either way, only the exception that unwinds the run's own call stack was ever delayed. The one unbounded wait on the main thread's own poll loop (`as_completed_promptly`) no longer uses a private lock-backed `Event` at all, closing the same exposure there outright rather than deferring around it. A related, separately-timed bug could also leave a branch running past cancellation: a signal landing on the main thread while it was still inside `ThreadPoolExecutor.submit` itself, before that branch's own future was ever recorded anywhere the cancel path looks, left nothing waiting for (or able to cancel) a branch the pool had already started running — the run still reported cancellation and exited promptly, but that one branch kept going, past the point its next step should have been stopped. Submitting a branch and recording its future now happen inside the same deferred region, so a signal landing at that exact point can no longer separate the two. The cancel path's own wait for an already-running branch to finish is covered by that same deferred region too, so a first signal landing during that wait can no longer cut it short and let the run report cancellation before every branch the kill couldn't reach has actually stopped. The cancellation token's own internal lock is covered as well: a first signal landing on the main thread while it briefly held that lock could previously leave a second Ctrl-C/SIGTERM unable to end the process immediately, as intended.
- **An interrupted loop keeps its finished passes for `--resume`.** A named loop stopped by
  Ctrl-C, SIGTERM or SIGHUP, or by a cancelled run, now records what it records on a failure:
  `meta.completed_passes`, `meta.completed_at`, and the interruption as `meta.error`
  (`Interrupted (Ctrl-C/SIGINT)`, `Interrupted (SIGTERM)` or `Interrupted (SIGHUP)`). It then
  re-raises the interrupt unchanged, so the exit code, cleanup and `finally:` behave as before.
  `cof run --resume` now continues at the first pass that didn't finish instead of running the
  finished passes again. This applies at any depth: nested loops, and a loop inside a `use`
  child with `runtime.state.record_children: true`. electricity's loop records the same thing
  when its run is cancelled.
- **A `parse: json` failure now records `meta.stdout`, `meta.stderr` and `meta.exit_code`**,
  also under `on_error: continue`, on both engines — the same raw-output fields a successful
  run of the same tool already records (a non-zero exit without `allow_nonzero` still has none
  of these to lose, and still leaves them null). Deeply nested stdout no longer lets a
  `RecursionError` escape uncaught; it fails as an ordinary "not valid JSON" parse failure
  instead, matching electricity. `parse: ""` is now treated the same as no `parse` at all, so a
  template that renders empty doesn't fail the effect.
- A `NaN`/infinite float used as a dict *key* (not just a value) now fails `{from: ..., as: json}`
  the same way on electricity as it already did on `cof` (`json.dumps(..., allow_nan=False)`
  rejects a non-finite key too).
- electricity's JSON reader now reports a leading UTF-8 byte-order mark exactly like CPython's
  `json` module does, so a `parse: json` stdout that starts with one fails with the same message
  on both engines.
- **A successful `reflector` records `meta.completed_at`**, like any other
  effect, on both engines. `cof run --resume`/`electricity run --resume`
  now skip a finished reflector whole, keeping its saved value and the
  record of its generated plan; a reflector that didn't finish still
  reruns from its start.
- **Documentation: `resume: restart` and `CIRCUITRY_SYSTEMONE_URL`.** The
  reference no longer says a restarted scope's saved children are unreadable
  (they are only not reused). The `systemone` page says a document run by path
  still wins over `CIRCUITRY_SYSTEMONE_URL` with its own `base_url`, as with
  `CIRCUITRY_COMFYUI_URL`. electricity's spec describes `resume: restart` (its
  IR must carry the key once electricity has `--resume`) and lists
  `CIRCUITRY_SYSTEMONE_URL` among the config overlays as `cof` only.
- **`http`'s `save_to`**: on a filesystem without hard links, the fallback's cleanup now catches
  any interrupt (not just `OSError`) between creating the placeholder and replacing it, so a
  `KeyboardInterrupt` there can no longer leave an empty file at the target name.
- **CEL error texts.** A missing map key, an out-of-range or wrong-type
  index, indexing a non-container, division by zero and modulus by zero
  are now one line, owned by Circuitry and identical in cof and
  electricity, never a container's contents, a Python tuple repr or a
  Rust Debug dump. The same now holds for an `int`/`uint` overflow, a
  map literal's duplicate or invalid key, selecting a field on something
  that has none, `in` against a type it can't search, and a map key of
  the wrong exact numeric type (an `int`-keyed map probed with a `uint`
  or a `bool` of the same value). An expression nested too deeply to
  parse now fails at validation the same way in both engines too, named
  at its own location, never the raw parser dump or the whole expression
  quoted back.
- **`--live-state` now shows a running effect inside a `flow: tree` loop pass or a `use` child** (inline, by `path`, with declared outputs, and nested either way inside the other), the same way it already did at the top level, in an `if` branch, or in a `flow: chain` loop pass — within the mirror's usual coalescing interval, including mid-run writes such as `meta.waiting_for`. `--out` and the final state are unchanged.
- **The `agent` tool records the model it actually ran.** When an `agent`
  effect's `params` set no `model`, `meta.raw.model` and `meta.live.model`
  used to stay `null` even though both CLIs report the model they used —
  Claude Code's `system`/`init` line, pi's own assistant message. Both now
  take that model, updated to the latest the CLI reports over the session; a
  `model` param still wins outright.
- **cyberdiner adapter: real tier names.** The adapter rejected every tier a real CyberDiner network serves — it validated `model:` against an invented `tier-1`…`tier-4` list. Tier vocabulary now belongs to the network: any non-empty `model:` is submitted as-is and expo's validation is the authority (its `400` surfaces through the adapter's actionable HTTP error path). `default_tier` now defaults to `cheap`, and the bundled `learn/cyberdiner_hello` example, README, and demo runbook use real tiers (`cheap`, `fast-cheap`, `fast`, `good-cheap`, `good`, `good-fast`, `alpha`). New optional `runtime.adapters.cyberdiner.valid_tiers` opts into client-side validation against your own list.
- `cof check` reports an invalid adapter alias even when no effect names it (for example one only `default_adapter` selects), and `cof run` fails with it before the first effect, so the two agree.
- CEL's unset-path rule now applies only to the `state.` paths evaluation actually reads: `has()`, `?:`, `&&`/`||` and `all`/`exists` guard a read the way CEL defines them, so `has(state.input.a.b) ? state.input.a.b.c : 'fallback'` and `false ? state.input.x.y : 'fallback'` give `'fallback'` instead of `null`, and `strict: true` raises only for an unset path whose read decides the result. An expression whose unset read doesn't decide the result now reports its other errors instead of being false. A non-boolean operand of `&&`/`||` (`false || 1`) is now an evaluation error instead of that operand's own value, matching CEL and electricity. Same in electricity. (#657)
- `cof check` rejects a bare name in CEL other than `state` (and `value`/`meta` in `expect:`), the CEL type names and macro variables: `unit.text` inside a loop now fails with `'unit' is a loop binding: in CEL, write 'state.unit'.` A name CEL can't resolve at run time is reported in one line (`undeclared reference to 'nope'`) instead of a dump of the CEL activation, which in `expect:` held the whole run state. Same in electricity, which also drops the `existsOne` macro cof never had. (#658)
- **A retried `use` no longer keeps an earlier attempt's child effects.** Each retry starts from a clean node. With `runtime.state.record_children`, or in full-namespace mode (no `outputs:`), a step that only an earlier attempt ran no longer appears next to the last attempt's. In full-namespace mode, a later step could read it as the `use`'s output (#659).
- **electricity: a decomposition child's own `flow: tree` loop no longer
  forwards a spurious `dispatch` event to `--events`.** A `use` child's own
  child store wires a `dispatch` callback that forwards to the parent; a
  decomposition child's never did on `cof run`, for either trigger. This
  also corrects the score trigger's own event output, not only the size
  trigger's.
- A missing, malformed, or non-object `--config` file now prints a single actionable `Error: …` line on stderr and exits 1 instead of dumping a traceback. Applies to every `-c/--config` command (`run`, `doctor`, `check`, `validate`, `list`, `info`, `eject`, `run-library`, `fetch`, `library refresh`, `gen`).
- **`cyberdiner` adapter — wire format now matches expo.** The adapter was speaking snake_case at a camelCase API and reading job fields from the response root instead of expo's `ApiEnvelope`, so every submit came back `HTTP 422 … missing field tierName`. Requests now send `{"prompt": …, "tierName": …}` (and only that — expo's optional `priority` is a future config knob); responses are unwrapped from `data` and read as `jobId` / `status` / `result` / `errorMessage`. Both terminal-success spellings are accepted (`complete`, which cookd's client polls for, and `completed`, which expo's report route writes). `GenerateResult.tokens_received` is populated from `tokensProcessed` — an approximation, since expo counts one figure per job rather than a prompt/completion split — and `raw` now carries `jobId`, `status`, `tierName`, `durationMs` and the full `data` object. A response without the `data` envelope raises a named, actionable error rather than silently yielding an empty completion. The fake-expo unit suite was rebuilt on the real wire shape, including a byte-exact assertion on the submitted request body.
- **surrealdb: works with SDK 3, alongside SDK 2.** The `surrealdb` tool
  plugin and the SurrealDB persistence plugin run SDK 3's builder-style
  calls and give the same values, `meta` and error texts as on SDK 2 for
  every mode, including record ranges (`"table:1..10"`) and a
  database-scoped sign-in. One change on both majors: a multi-statement
  `query` now fails when any of its statements fails, where SDK 2 returned
  the first statement's result. A request that times out is reported as a
  timeout rather than as an unreachable server, and SDK 3's default
  30-second request timeout no longer cuts off a long query. The
  `surrealdb` extra allows either major (`surrealdb>=2,<4`).
- **idea-farm submission backpressure.** The `cyberdiner` adapter gained an
  opt-in `max_in_flight` cap (`runtime.adapters.cyberdiner.max_in_flight`): a
  caller past the cap blocks until a job completes instead of bursting every
  submission at the fleet at once. The idea-farm service wires it via a new
  `MAX_IN_FLIGHT_JOBS` env var (default `4`, below `theme_rounds`'
  `max_concurrency: 8`) so rounds no longer outrun CyberDiner's claim window
  and die `TimedOut`. Its run-summary log line now also reports
  `gap_ideas=ran` or `gap_ideas=skipped (no content)`, distinguishing a
  healthy skip of the rescue round from an actual failure.
- **The `toon` extra installs from PyPI.** `toon = ["toon-format @ git+..."]` used a direct-URL
  requirement, which PyPI refuses to accept on upload; it now points at `toon-format>=1.2,<2`,
  the published package.
- **`cof run --last`/`electricity run --last` now work from another directory.** The stash records the absolute working directory the run itself used; a replay from elsewhere resolves the stashed, relative `orchestration`/`--config`/`--state` paths against that directory instead of the replaying invocation's own cwd, and prints one line naming what it resolved. A stash written before this change, or one replayed from the same directory it was written in, still works exactly as before. The Runs view's own `--last` replay (`Ctrl-R`) resolves the same way.
- **A `--last` stash that can't be parsed now gives a one-line error naming the file, never a traceback**, at the same exit code `--last` already uses for "no previous run" — on both engines.
- **`scripts/install.sh` now requires Python 3.10**, matching the package's own `requires-python`; it previously accepted 3.9.
- **A regression test now renders every `cof`/`electricity`/`osi` command's `--help` and fails if any of them cites an issue number.**
- **`cyberdiner` adapter — expo's server-side claim timeout now ends the poll loop.** When no cook claims a job, expo's timeout service retires it after ~5 minutes (`job.timed_out`, `reason=claim_timeout`). That status was not in the adapter's terminal set, so it kept polling a job expo had already declared dead until its own `timeout_seconds` (default 600) expired — roughly doubling the cost of every claim timeout and reporting it as `timed out after 600s waiting for job N`, which blames the client's clock for a server-side outcome. The timed-out status is now terminal and raises a distinct, actionable error: `cyberdiner: job <id> timed out server-side before being claimed (reason=claim_timeout) — no cook served tier '<tier>' in time`, with expo's `errorCode`/`errorMessage` appended when present. Status matching is folded to lowercase alphanumerics, so the camelCase wire value (`timedOut`), the Rust enum spelling (`TimedOut`) and the event-name spelling (`timed_out`) are all recognized — the same defensiveness already applied to `complete`/`completed`.
- **Interrupted runs now agree across engines.** An interrupted `use`
  effect and a named `if` branch end `ok: false` in `--events`, with the
  interrupt's error recorded on their own node, the same way an
  interrupted `dynamic` already does, and so do the containers around
  them; they no longer report `ok: true`. A `tool` step killed by the
  interrupt inside a tree-flow loop branch is left unfinished, as it
  already was outside a tree branch: no `end` event and no record, so
  `runtime.last_run.totals.effects_run` agrees too. Every container
  reports the run's own interrupt text (`Interrupted (SIGTERM)`, ...),
  never a worker thread's own cancellation message. `cof run --resume`
  still reruns every one of these.
- **A signal during `finally:` no longer skips the rest of cleanup.** The
  first SIGINT/SIGTERM/SIGHUP that arrives while a `finally:` block's own
  step is running lets that step, and every step after it — including
  one still inside a nested `finally:` — finish before the run stops as
  interrupted, instead of killing the running cleanup step outright or
  abandoning the rest of an outer `finally:`'s own steps. A second
  SIGINT/SIGTERM still ends the process at once, as before. An ordinary
  failure during `finally:` cleanup is still handled as an ordinary
  failure, not reported as this run's own interrupt.
- **An interrupt is never lost.** A signal that arrived while a `dynamic`'s
  own `finally:` ran, right after its body already failed and `on_error:
  continue`/`skip` absorbed that failure, used to be dropped whenever
  nothing ran after that `dynamic` — the run ended `ok: true`, exit 0,
  with no trace the signal ever arrived. The same could happen one level
  further up: a `use`, a `dynamic` with no `finally:` of its own, or a
  loop with `on_error: break` (or `continue` on its last pass) could absorb a nested effect's
  already-settled failure and swallow the pending signal along with it.
  Every one of these now ends the run `ok: false`, exit 130/143/129, on
  both engines, the same way it already did when another effect followed
  the absorbing one. A cleanup step that itself fails after sending the
  signal is now also reported as the interrupt on electricity, matching
  cof. The existing rule stays: with no `on_error` anywhere in the chain,
  the original failure still wins over a later signal (exit 1).
- **A generated-plan refusal now names the generating effect by its run-absolute path, on both engines, everywhere one can run.** The "add 'X' to allow_tools on `<path>`" refusal (and decomposition's/splitting's own "generated by decomposition/split of `<path>`" refusal) used to name a reflector, `use` child, or decomposing prompt by its path *relative to the pass or child document it ran in* whenever that wasn't the run's top level — inside a `flow: tree` loop pass, a `flow: tree` dynamic branch, or a `use` child — so the same run's error prefix (`prime.fan: loop 'fan' iteration [0]: ...`) and the refusal's own "add it to allow_tools on ..." named two different paths for the same effect. Both now use the run's absolute path consistently (`prime.fan.iter_0.plan_it`).
- **`cof check` now compiles a `use: path:` child the same way a run would.** A child outside its own project boundary (an escaping `{file: ...}`), with a schema error, naming an unknown concurrency group, or failing two `use: path:` levels down, now fails the root's own check — named by its own path relative to the root, with the same error message a run would raise reaching it, in both text and `--json` output — instead of passing the root silently. A failure absorbed anywhere on the path down to it — the failing `use` itself, or an enclosing `use`/`dynamic`/`loop` in the same document or in one above it, under an `on_error` that absorbs a failure anywhere in its own subtree — is a warning instead, since the run swallows it there too; an `if`'s own `on_error` never counts, since it covers only a failed condition, never the branch it takes. A legacy `use: orchestration:` child resolved through the library runs limited in the same walk, confined to its own cached tree, same as the run itself treats it once it falls back.
- **A `github` library source now fetches the prompt files its documents reference.** Refreshing a source used to sync only `*.yml`/`*.yaml` files and the manifest, so a document naming a prompt file with another extension (`template: {file: voice.md}`, a declared `prompts:` entry, a message's `content`) would fail once run from the cache — the file was never downloaded. A refresh now also fetches every prompt file one of those orchestrations references, confined to the source's own `path` exactly like a local document's `{file: ...}`. A reference that is missing from the repository, or that would escape the source's own `path`, is skipped rather than failing the whole refresh — it's reported as a warning in the refresh's own output, and the document that names it fails at check or run time instead, the same as a local folder source's own missing file would. A fetched prompt file is never listed as a library entry. Refreshing an unchanged commit still fetches a prompt file a cached document references but that's missing from the cache, so a cache made before this fix works again after one refresh. A changed prompt file still makes a refresh-to-a-new-commit ask for capability consent again.
- **Loop iteration bindings now survive a nested `dynamic`.** A `dynamic` grouping steps inside a loop body — `loop → dynamic → prompt`, or the `loop → if → dynamic → prompt` shape LLM-generated orchestrations reach for — executed against its own store namespace only, so the iteration binding (`{{item.*}}`), `{{_loop_index}}`, root inputs, and absolute `{{prime.*}}` paths all rendered empty. `cof check` passed and the run "succeeded" with garbage prompts, since only execution could catch it. Loop bodies and conditional branches now hand nested dynamics the same context they render their own children against, layered under the dynamic's store namespace so short sibling paths inside it keep resolving (the nearer node wins a name collision). The same omission in `ConditionalRuntime` meant an `if → dynamic → prompt` lost root inputs even outside a loop; fixed alongside.
- **`postgres` tool: preflight probes the right host.** `PostgresPlugin.check()`
  now resolves the endpoint it probes the same way `execute()` connects —
  its own `host`/`port` config, then `DATABASE_URL`, then `PGHOST`/`PGPORT`,
  then `localhost:5432` — instead of always defaulting to `localhost:5432`
  regardless of `DATABASE_URL`. A multi-host `DATABASE_URL` probes its first
  host; a Unix-socket host is not TCP-probed. The failure message now says
  what's actually missing (the driver hint only when the driver is missing,
  the unreachable `host:port` otherwise) and never includes the DSN or its
  credentials.
- **The `agent` tool's Claude Code engine now fails a turn that ends without
  its own result line**, instead of succeeding with empty text from whatever
  JSON line happened to print last. Both engines.
- **A `pi` or `claude_code` reply containing U+2028, U+2029 or U+0085 no longer fails "without an answer."** Both adapters, and the `agent` tool, read a CLI's one-JSON-object-per-line output by splitting only at `\n` now, never at the wider set of characters `str.splitlines()` also treats as a line boundary — a Node CLI's own JSON output leaves all three of those raw inside a string, and the wider split used to cut the line carrying the answer in two.
- **A streamed reply through `ollama`, an OpenAI-compatible adapter or `anthropic` containing U+2028, U+2029 or U+0085 no longer silently loses that chunk.** All three now split their collected NDJSON/SSE body only at `\n`, the same shared rule #871 gave `pi` and `claude_code` (moved into its own module, `circuitry.line_split`/`electricity_value::pycompat::split_json_lines`, rather than duplicated) — a server leaving one of those three characters raw inside a JSON string value (valid JSON; none of them needs escaping) used to cut that line in two, and neither half parsed, dropping the chunk's text with no error.
- **Loop bodies have a portable within-iteration sibling reference.** A chained
  body — step 2 reads step 1 — previously had no spelling that worked in every
  loop: `{{prime.<step>.value}}` resolved only in unnamed loops, the bare
  `{{<step>.value}}` only in named ones, and adding or removing a loop's
  `name:` silently broke every body template the other way. Both forms now
  resolve everywhere, through a scope chain (current iteration → enclosing
  scope → root state) applied in named and unnamed loops, `chain` and `tree`
  flow, and — new — in `while` conditions, which see the pass that just
  finished under the same names. `cof validate` gained two warnings for the
  spellings that misbehave silently: `iter_<N>` used inside the loop it names
  (renders pass N's stale output in every pass, rather than failing) and
  `prime.<loop>.<step>.value` (never resolves; `prime.<loop>` holds `iter_<N>`,
  `collected` and `meta`). The bundled `patterns/critique_refine_loop` had the
  first of those bugs and now reads its critique from the current pass.
- **A streamed reply's unparseable line is no longer silent.** The `ollama`,
  OpenAI-compatible and `anthropic` adapters skipped a stream line that
  wasn't valid JSON (or wasn't a JSON object) without a word, on both
  engines; a successful reply missing text from that line gave no sign
  anything had gone wrong. The attempt still succeeds, but now carries a
  warning naming the adapter, the number of lines skipped, and the start of
  the first one. A line skipped by design (blank, a comment, an `event:`
  line, `[DONE]`) still produces neither a warning nor an error.
- **electricity: a pending `meta.live` update no longer waits for the next delta.** A streamed `prompt` effect's live state publishes a pending update as soon as the one-second interval is up, whether or not another delta has arrived by then, matching `cof`. The wait is woken the moment an update becomes pending, never a fixed tick.
- **A `use` input written as `{from: <path>, default: ...}` is refused when the document loads**, on both engines, instead of reaching the child as a literal `{"from": ..., "default": ...}` mapping with no warning. A `use` input's reference is `{from: <path>}`, optionally with `as`, and takes no `default`; the error names the effect and the input and says what happens without one. Every other mapping — `from` with an unrelated key, or a non-string `from` — still reaches the child as that literal value, as before.
- **`cof run` no longer leaves a tool step's process running, or waits for
  it forever, when a cancel signal (SIGINT/SIGTERM/SIGHUP) arrives in the
  narrow window while that step's process is starting.** A cancelled run
  now always ends its own process and never waits for one it has not
  killed. The `service` tool's own process creation is covered the same
  way: a signal that lands as a service starts, or before its record is
  saved, leaves neither a process nor a record behind.
- **The Flow screen's `enter`, and its `[`/`]`, close three small gaps.** `enter` on a finished lane that is itself a quick-finished step, at a parallel section's own level, goes into it or opens it on the first press, instead of needing a second — the band there never merges its own lanes into one quick-steps row the way plain siblings do, so `enter` must not arm that in-place-open target for one. The Tape and the Flow now keep separate sets of opened quick-steps groups; the Signal keeps following the Tape's, since it folds the very same rows. `[`/`]` on a full-screen step now clears the Flow's land-back flag, the same as every other key that turns follow off there, so a later `↑`/`↓` can no longer turn follow back on by itself afterwards.
- **`retries: {backoff_ms: 0}` means no wait between attempts** (#926), on a prompt, a tool and a `use` effect alike (an `expect:` failure included), on cof and on electricity. Only a missing `backoff_ms` gets the default of 1000 ms; the orchestration reference's `retries` rows say so.
- **`osi watch` draws the whole plan of a run whose document requires an input.**
  `osi watch --plan`, and a run attached from the Select screen, compile the plan
  with the watched run's own inputs, read from the first state of the run osi sees
  (with `osi watch`'s own `-e` entries laid over them), so the steps still to come
  show as waiting on the Tape and the Flow, on both engines. The plan follows each
  run: one that starts in the same directory compiles its own. A plan osi can't
  compile is said on the status line of every screen; nothing is written to the
  terminal under the TUI, and the header row is drawn clean.
- **osi shows a run started from an earlier run's saved state in the plan's order.** On the Flow, on the Tape and in the header's counts, a step the saved state holds as finished waits in its own place until the run reaches it, instead of reading as done ahead of the steps before it, on both engines. The run history learns usual times only from what the run itself ran.
- **A lane's text stays inside its band in the Flow.** `osi` cuts a long step
  name with `⋯` so the band's edge and the next station stay whole and the
  lane still shows its `17 of 30` or its elapsed time.
- **A loop that ran once reads `1 pass` everywhere in `osi`.** The Tape, the
  Signal, the Flow, its Story and the Store say `1 pass`, never `1 passes`.
- **osi: a directory-permission warning no longer lands on the drawn
  screen.** While the TUI is up, a run registry or history directory that
  other users can read, or a history record that can't be written, is said
  on the status line; `--log`, `--glance` and plain output still print it
  on stderr.
- **osi's plan holds the steps of a `use` child that declares inputs, and finds the child where the run does.** The steps of a `use: path:` child whose document declares a required input show as waiting on the Tape and the Flow until they start, and the run history names each of them instead of recording them under `(other)`, on both engines. osi looks for the child as an absolute path, then relative to the working directory when osi starts the run, then relative to the parent document's directory, the order both engines use. When a child document doesn't compile, osi names it and says why on the status line on a run's own screens, and on stderr in plain output; a child osi finds nowhere is left out with nothing said.
- **A finished pass's lane on `osi`'s Flow shows how long the pass took.** The
  time runs from the first start to the last end of the pass's steps; a pass
  with no measured time shows none, never `0.0s`.
- **A model-mode condition keeps its spaces on `osi`'s Flow.** Its station shows the
  template's words with one space for each run of whitespace or line break, cut to
  the station's width; a CEL condition is drawn without spaces, to fit its station.
- **osi's pass pane keeps step names apart from their values.** On the Flow screen, a long step name no longer runs into its status: the column widens to fit it, and a very long name is cut with `⋯`. The pane's title names the pass once, `Pass 1 · Selected`, or `Pass 1 · repo-a · Selected` when the pass has a label (#947).
- **`osi`'s Totals row shows what the run cost.** `Cost ≥$0.40` while the
  run goes on and `Cost $1.91` once it has ended. When calls that report no
  price, such as a CLI agent or a local model, used 1% or more of the
  tokens it says so and keeps the `≥`: `Cost ≥$1.79 · 4% unpriced`. A run
  that ended while an agent was still working counts what the agent had
  cost so far, and keeps the `≥` too. It always read `Cost —` before. In a
  narrow pane the row shortens instead of cutting a figure. (#950)
- **`osi`'s `% Usual` is one figure on every screen.** While a run goes it
  compares the finished steps that have a usual figure with those figures; it
  no longer reads thousands of percent over for a run with steps its history
  doesn't know. A run that succeeded is compared as a whole with the usual
  run; one that failed or was cancelled keeps the figure of the steps it
  finished. (#951)
- **osi: an agent working through a long model turn no longer reads
  `stopped`.** While its step runs, osi says how long the agent has been
  quiet (`turn 12 · quiet 41s`) on every screen; `stopped` is only for an
  agent whose step or run has ended.
- **osi: a run is in the history as soon as it ends.** osi used to write a
  run's record when it was closed, so a run left open on its ended screen
  was missing from Recent Runs and from the usual times of the next run.
  When another process has the history file locked, osi writes the record
  once it is free, and waits at most two seconds for it when it quits.
- **osi: `osi watch --log` records the run it followed when that run ends.**
  An engine writes `--out` last, so a watch that stopped a moment earlier
  found no `state.json`, or an earlier run's, and exited 0 with no history
  entry for the run and "aborted (no final state)" as its last line. It takes
  the final live state then, and for a run with no `--live-state` it waits for
  `--out` while the engine is alive, at most two seconds. There is still no
  entry for a run that leaves no final state (neither `--live-state` nor
  `--out`, or an engine killed before it wrote one), or, with a warning, when
  another process keeps the history file locked for two seconds. The full
  screen's finished run is the followed one too, never an earlier run's
  `state.json`.
- **osi: an agent's transcript lines from other runs are left out.** A document that names a fixed `transcript` path keeps every run's lines in one file, and osi took them all as the step's own. The calls, their count, the last reply and the test outcome of an agent now come only from the lines written between the step's start and its end.
- **osi shows a finished agent step's calls after a later run wrote to the same transcript.** The pane read the
  last 64 KiB of the file, which held only the later run's lines; it reads the 64 KiB before the step's end.
- **osi's Flow names a failure in its Story by its items.** A check that failed in a loop reads `✗ repo-b › coverage`, as its row on the Tape does, and not the path of its state.
- **osi's Help lists `0 1 2 3` only where those keys work.** Below 80 columns a run has its Tape alone, and the Help of the Tape and of a full-screen step leaves them out, as the key bars do.
- **`q` right after `esc` always ends `osi watch`.** A terminal sends the same
  bytes for `esc` and then `q` as for Alt+q. When osi read the two at once it
  took them for one key, which closed the Help overlay and left osi running.
  `esc` followed quickly by any key counts as both keys, on every osi screen.
- **osi: Runs' clock says which day a time is on (preview).** With runs from
  different days on one clock (`t` on Runs), a tick at midnight reads as its
  date (`Jan 2`), and the first time on another day, a run's end and the peak
  have their date in front of them. Ticks more than 12 hours apart are whole
  days apart. (#988)
- **osi: the Signal counts every pass, each at its own time (preview).** The
  prompts of an unnamed loop that sent equally many tokens were all drawn at
  the last one's time, with a peak that never was. Past 50,000 steps the
  ledger, Biggest Calls and the chart stopped counting, and said less than the
  Totals row. A new pass of an unnamed loop has its own tokens from its start
  on, not the last one's, and a retried call has its model and its turns.
  (#989)

### Changed

- **`cof list / run / info / eject` use slash-delimited names.** `cof run hello` is now `cof run learn/hello`; `cof run article-summarizer` is now `cof run recipes/article_summarizer`. Bare last-segment names still resolve when unambiguous.
- **Test isolation in `use`** — child effects now land at `prime.<use_name>.<child_effect>.value` by default (full-namespace mode). Existing tests/orchestrations that declared `outputs:` or used a child `interface:` are unaffected.
- **`on_effect_complete` now fires on the failure path.** Prompt, tool, loop
  and dynamic effects previously re-raised without firing the hook when
  `on_error: fail`, which would have left the new `on_effect_start` unclosed.
  They now fire it — the node carrying `meta.error` — before re-raising, so
  start/complete pairs stay balanced when an effect fails.
- **Complexity signal names: `output_type` → `prompt_type`, `schema_shape` →
  `output_schema`, `structure` → `structural_position`.** The renamed keys show
  up in `circuitry.core.complexity.SIGNAL_NAMES` and `DEFAULT_WEIGHTS`, in a
  `ComplexityScore`'s per-signal breakdown, and in the `meta.complexity.signals`
  mapping a scored prompt effect writes to state — so a CEL condition addressing
  `…meta.complexity.signals.schema_shape.contribution` should now address
  `…signals.output_schema.contribution`. Configured weights are unaffected: the
  new names are the ones `runtime.complexity.scoring.weights` already
  documented and accepted.
- **Tooling.** `requirements-dev.txt` now pins `ruff<0.17` in addition to its
  existing floor, so a local `ruff check .` and CI's always see the same rule
  set. `CLAUDE.md`'s verification recipe now says explicitly to install from
  `requirements-dev.txt` rather than trust a `ruff`/`mypy` already on `PATH`.
- Rewrote the README as a three-act guide — **Basics / Cybernetics / Complexities** — with a running dinner-party example, Gordon Pask epigraphs, complexity-layer coverage (scoring, routing, decomposition, `cof score`, `cof tui`), and an embedded shape-of-the-language figure.
- **CEL expressions now fail loud instead of silently meaning `false`.** `cof check` parses every `mode: cel` expression at compile time and rejects what the evaluator cannot run — `!` negation, `has()`, the `.filter()`/`.map()`/`.all()`/`.exists()`/`.exists_one()` macros, comprehensions and the ternary `? :` — naming the effect and the expression (`CEL expression at 'prime.effects[0]' (effect 'gate'): CEL negation '!' is not supported yet; write '== false' instead.`), alongside the existing `state.*` namespace and 4096-character guards. At run time a translation, parse or evaluation failure raises a typed `CelEvaluationError` carrying the expression and its cause: the conditional (or loop `while`) records it on the effect's `meta.error` and the run finishes `ok=False`, the same shape a failing tool effect has, rather than quietly taking the `else` branch. `on_error: continue` still falls through to `else` — now as an explicit opt-in, with the error recorded. Reading *unset* state stays false and is not an error: a `state.` path that is missing or resolves through `null` makes the whole expression `false` by rule (decided before evaluation and logged with the offending path), so a disabled node's downstream condition still takes `else`; unlike the old error-swallowing, this now also covers negative tests — `state.prime.goal.value != ""` against an unset value is `false`, not `true`. A loop `while` condition that errors under `on_error: break`/`continue` terminates the loop with the new reason `condition_error` instead of spinning to `max_iterations`.
- **`mode: cel` now runs real CEL.** The regex→`simpleeval` translator behind `if.expr` and `while.expr` is replaced by [cel-python](https://pypi.org/project/cel-python/), a conforming [CEL](https://github.com/google/cel-spec) implementation, and `cel-python` becomes a core dependency (`simpleeval` is dropped) because CEL is a core language of the DOL. Everything #184 had to reject by name now works: `!` negation, `has()`, the `?:` ternary, the comprehension macros (`all` / `exists` / `exists_one` / `map` / `filter`), the standard function library (`size()`, `int()`, `string()`, `matches()`, `startsWith()`, …), list/map literals and `in`. Equality follows the spec rather than Python, so `1 == true` is `false` while `1 == 1.0` is still `true`; `&&`/`||`/`!` remain the only boolean spellings that parse. Expressions are parsed once and cached by source, so a loop's `while` pays the parser only on its first iteration. `cof check` validates with the same parser — the "known-unsupported syntax" heuristics are gone, and a non-CEL expression is reported as `expression does not parse` naming the effect. Two long-standing translator bugs disappear with it: a `state.x.y` path written *inside a string literal* is no longer rewritten as a state read, and the `state.<input|prime|runtime>` namespace check now reads paths off the parse tree instead of matching a regex over the source. `state` is still the only binding in scope and values are converted into CEL's type system on the way in, so no expression can reach a Python object's attributes or class.
- **`strict: true` on `mode: cel` conditionals and loop `while`s.** By default an unset `state.` path still makes the whole expression `false` and logs a warning naming the path — the disabled-effects contract from #187. Setting `strict: true` beside `mode: cel` turns an unresolved path back into a `CelEvaluationError`, so a condition where a missing field must not silently pick a branch (an order-exit rule, a safety gate) errors the effect and honours `on_error` instead of failing open. A path passed to `has()` is exempt from the absent-state rule anywhere in the expression, so `has(state.prime.x.value) && state.prime.x.value > 1` evaluates properly rather than collapsing to `false`.
- New `learn/cel_showcase` curation orchestration: one branch per CEL construct, including the typed-equality and `strict: true` cases. `cof run learn/cel_showcase -e role=admin -e scores='[10, 0, 95]' -e tier=pro`.
- **Saved state holds each loop's final pass once.** A named loop's `last` is written to `--out`, `--print` and the `--live-state` mirror as a reference to the pass it aliases, `"last": {"$ref": "iter_<N>"}`, instead of a second full copy (nested loops copied it again at every level: 22–52% of a large `state.json`). Run-time reads of `prime.<loop>.last` are unchanged, and a saved state passed back with `--state` (or as `initial_state`, or opened in the TUI's Runs view) has its references relinked, so `last` reads the same as in the run that wrote it. State files that hold full `last` copies still load. (#220)
- **`--live-state` coalesces its writes and keeps file I/O off the run.** The mirror used to re-serialise and rewrite the whole state on every write, in the thread that made it (and, for `Store.set`, under the lock tree-flow branches share). It now writes the initial snapshot up front (an unwritable path still fails the run; a write that fails later never fails the run, but is folded into one `RunResult` warning `run` prints, instead of one per failure), then records each write and returns; a writer thread serialises the newest state at most once every 0.5 s (`LIVE_STATE_INTERVAL_SECONDS`) and writes the file outside the store lock, and a final write when the run ends — success or failure — makes the mirror equal the `--out` state (it used to miss what was recorded after the last effect, such as `runtime.last_run.completed_at`). On a synthetic nested-loop run with 800 prompt calls, mirror writes dropped from 802 (1.56 GB, 5.8 s spent in the callback) to 7 (14.5 MB, 12 ms). (#220)
- **Loops no longer cap at 100 iterations unless you set `max_iterations`.** The runtime used to default every loop's `max_iterations` to 100 without saying so — an `each` loop over more items than that, or a `while` loop whose condition never converged, silently stopped short and left the run green. `max_iterations` is now `None` (no cap) unless the orchestration sets it: an `each` loop runs every item in its collection, and a `while` loop runs until its condition is false. A loop node's `meta` no longer records a `max_iterations` it was never given. `max_iterations` (and #209's fail-fast/`truncate` behavior) work exactly as before whenever it *is* set. The schema's `max_iterations` minimum is now `1` — `max_iterations: 0` is a schema error (`cof check`) instead of silently becoming 100.
- **TUI cohesion pass — keyboard-complete, one theme, no blank panels.** Every
  control in every view is now reachable without a mouse. `Tab` belongs to view
  navigation, which had left each screen's own widgets with nothing to hand the
  keyboard on: `Ctrl-N` / `Ctrl-B` are the focus ring, so the Run view's adapter
  and model dropdowns, the Library's three panes, and the Runs path box are
  keyboard-reachable for the first time. `Ctrl-Q` joins `Ctrl-C` as a
  priority-bound way out from anywhere. Colours are read from the running
  theme rather than written out as ANSI names, so the run tree stays legible on
  a light terminal, and there is one tick and one cross across the app
  (`circuitry.tui.theme`) instead of two lookalike pairs. The Run view says so
  when there is nothing to run instead of offering an empty dropdown, hides its
  totals footer until there is a run to total, and the Chat transcript opens
  with a line rather than a blank box. Home rows ellipsise at narrow widths
  instead of stopping mid-word, and the footer spends its cells on `? Help`
  rather than on a command-palette hint the overlay already lists. A scripted
  keyboard-only walkthrough (explore → create → profile → run → inspect) is
  checked in as a pilot test, and it is banned from touching a widget directly
  — if a leg of the journey needs a mouse, it fails.
- **`cof check` warns when `loop.min_iterations` is set on an `each` loop.** It has no effect there — an `each` loop always runs exactly once per collection element — and only ever changes behavior on a `while` loop. The docs now say so explicitly.
- **`cof gen --out` now writes the generated orchestration itself**
  (default `./<name>.<ext>`), matching `cof wizard --out`, instead of the
  run's own live state JSON. The live state JSON moved to a new
  `--live-state` flag.
- **One tool result failure contract.** `ToolResult` gains an `ok: bool`
  field; `ToolRuntime` now sets `meta.error` and applies the effect's
  `on_error` whenever a tool fails, whether the plugin raised or returned
  `ok=False`. `meta.exit_code` now means a process exit code only (binary,
  shell and other process-backed plugins) and is `None` for everything else.
  HTTP-family plugins (`http`, `web_fetch`, `webhook`, `linear`) fail by
  default on a 4xx/5xx response instead of silently succeeding with the
  error body as `value`; each has a `fail_on_error: false` param that
  restores the old always-succeeds behaviour, and the HTTP status now lands
  on `meta.status_code`. Soft-outcome plugins (`wikipedia`, `dns`,
  `port_check`, `validate_yaml`) keep `ok: true` and report their own
  outcome via `value`/`raw` fields — a page not found or a closed port is a
  successful check, not a tool failure. A tool effect's `meta.raw` is now
  populated from `ToolResult.raw` (redacted, size-capped at 64 KiB) for
  every tool effect; prompt effects still never set it. See the `tool`
  effect reference and [Errors](docs/guidebook/05-errors.md).
- **A file you run by path is trusted again; documents that arrive another way stay limited.** `cof run ./my.yml`, `cof check` / `cof score` / `cof doctor --orch` on a path, a local file run or validated in the TUI, the SDK's `run_orchestration(orchestration_path=...)` / `validate_orchestration` and `RecurringScheduler` jobs apply the document's whole `runtime:` block and `plugins:` list, as before the host-settings limit: naming the file is the decision to run it. When that includes host settings (any `runtime` key other than `complexity` / `state`, or a `plugins:` entry config does not list), `cof run` prints one line on stderr and `cof check` shows it too, e.g. `Applied host settings from my.yml: runtime.adapters.openai.base_url, plugins: acme.telemetry` — key paths only, never values. A library name (bundled, folder or github source), `cof run-library` / `run_shared_orchestration`, the MCP `run_orchestration` / `validate_orchestration` tools, the REST trigger and generated plans stay limited to `runtime.complexity` / `runtime.state`, with the existing warnings. `run_orchestration`, `validate_orchestration` and `ScheduledJob` take `trust_document=False` to opt a path out; `RunRequest.trust_document` and `validate(trust_document=)` default to `False`. `cof run --last` and the TUI's replay keep the original run's trust. `cof fetch` then `cof run ./file.yml` is running the file by path, so read fetched files first. Project configs still need `cof trust`, and `trust_orchestration_runtime` still trusts every document (now with the same notice).
- **Docs.** The README is a shorter tour, and the docs call a run's state tree the *shadow state*: a tree with the same keys as the orchestration, holding what each effect produced.
- The README and the Guidebook now teach through one running example of an agent at work: an issue-to-fix agent that triages an issue, gathers context with `ripgrep`, `git` and `gh`, plans a fix, patches the code until the tests pass, and opens a pull request. It replaces the dinner party. Chapter 14 is now [Issue to pull request](docs/guidebook/14-issue-to-pull-request.md) (it was *The whole meal*), and every behaviour the chapters describe was re-run against a scripted model, stand-in tools and a throwaway repository.
- **mcp SDK 2.0 is now required** (`mcp>=2.0,<3`). 2.0 renamed `FastMCP` to
  `MCPServer` and moved it from `mcp.server.fastmcp` to `mcp.server.mcpserver`;
  `circuitry-mcp` targets the new name. The `mcp` tool provider's
  streamable-HTTP transport follows the same rename
  (`streamablehttp_client` → `streamable_http_client`) and now passes headers
  through an SDK-built httpx client, since 2.0 dropped the `headers=` kwarg.
  stdio and SSE transports are unaffected. **mcp 1.x will no longer import.**
- **Explicit ruff rule selection** in `[tool.ruff.lint]`. Ruff's default rule
  set is not stable across releases — 0.16 promoted several hundred rules into
  it and turned a green tree red with no code change. Rule adoption is now a
  deliberate config commit, and the nine deliberately-disabled rules are
  justified in-file. The `ruff<0.16` / `mcp<2` emergency pins are gone from
  `requirements-dev.txt`; the mcp bound now lives in `pyproject.toml`.
  Adopting the rule set is a wide but behaviour-preserving sweep across the
  tree — PEP 604 unions in place of `Optional[...]` (UP007/UP045), sorted
  `__all__` (RUF022), sorted imports (I001), and `next(iter(x))` over
  `list(x)[0]` (RUF015).
- **Prompt text no longer HTML-escapes.** In a `prompt` effect's `template`/`messages`, a `yield` effect's `template`, a declared prompt, or a prompt file, `{{x}}` now inserts the value as it is, like `{{{x}}}` — prompts are not HTML, so escaping only corrupted quoted text, code, JSON and XML-style tags. Every other template (tool `params`/`prompt`, `params_json`, `use` `inputs`/`inline`, asset refs) keeps Mustache's default escaping.
- **Retries: one rule for `created_at` and `retries_used`, tools, prompts and `use` alike.** A retried tool's or `use` effect's `meta.created_at` is now the start of its *first* attempt, not its last, so a duration computed from it includes every attempt's backoff — the same rule a prompt already followed. `meta.retries_used` is now set on a failed outcome too, for tools, prompts and `use` alike, not only a successful one; it stays absent (not `0`) when the first attempt is also the last (#421).
- **`cof run --resume`/`electricity run --resume` rerun a finished `use`
  whose inputs changed.** A finished `use` whose inputs, resolved against
  the resumed run's own `-e` values, no longer match its recorded
  `meta.inputs` now reruns, along with everything after it in the same
  chain. A resume whose run inputs differ from the saved run's warns once,
  naming each changed input; one with unchanged inputs behaves as before.
- **`tokens_sent` now means the same thing on every adapter: every input
  token the provider counted, cache reads and writes included.** The
  Anthropic adapter's `tokens_sent` (and the streamed `meta.live.tokens_sent`
  reported from `message_start`) previously counted only `usage.input_tokens`,
  excluding the cache; it now adds `cache_read_input_tokens`/
  `cache_creation_input_tokens` when the response carries them, matching the
  agent CLIs' and OpenAI-compatible adapters' existing behaviour. This raises
  `tokens_sent` (and any total derived from it) for a prompt that hits
  Anthropic's prompt cache; it does not change `tokens_received` or cost.
- **The `agent` tool's compact transcript is now JSONL**, written as the session goes rather than only after each turn finishes: one JSON object per line, each with a time, a `turn` header before that turn's CLI call starts, a `tool_start`/`tool_end` pair per tool call (with a short, content-free target and, for a recognised edit/write/multiedit call, line counts), and a `reply` line with the first 300 characters of a reply's text. The file exists, with its first `turn` line, from the moment the first turn's CLI call starts — so a turn that fails before completing one can now leave a transcript file with real content in it even though `meta.raw.transcript` is still `null` for that attempt (it's removed along with the rest of the session's scratch files unless `params['transcript']` named its own path). A turn failing before the session has an id or an earlier turn has completed still raises instead of returning an `ok: false` result — but what decides that is now an explicit flag (whether a turn has ever completed), not `params['transcript']`'s own file already existing, so a `params['transcript']` path left over from an earlier, unrelated run no longer turns a true first-turn failure into an `ok: false` result the way it did before this change: it raises instead.
- With `enabled_adapters` set, a document's `runtime:` can no longer define or retarget an adapter alias; `runtime.adapters.<name>.adapter` from a document is ignored with a warning.
- A document's own `runtime.adapters.<name>.api_key_env` no longer has any effect: it is ignored with a warning, the same way a disallowed alias retarget is. Set `api_key_env` in config instead. `api_key_env: null`, or any other non-string value, is now a config error rather than a silent fallback to the adapter's default variable.
- osi's home screen (`0`) is now the Tape, replacing the Overview: one time axis with the run's own token bars, the Now band, the rows ahead with their usual tokens from history, and a detail pane for the selected step. Every screen now shares one header band, status line, key bar and Totals row; Time, Flow and Cost keep their own panels and keys unchanged. Every theme grows the design's colour roles (running is now the primary accent, not yellow), and the scope icon's own animated trace takes the header band's `osi` word instead of a separate icon. Theme cycling moves from `t` to `T`; the Tape's own `t` swaps its token column for the deviation-from-usual view and `p` toggles prompt previews (on by default at 120 columns and up, off below). `Tab`, `z`, `v` and `←`/`→` are gone from the Tape; they stay live on Time, Flow and Cost until their own redesign. Signal, Flow (as a rail) and Store (screens `1`-`3`) keep today's Time/Flow/Cost rendering and chip names until their own parts of the design land.
- The Tape's detail pane now shows down to 100 columns (not just 120), and a manual move that lands the selection back on the row follow would itself have picked turns follow back on automatically, without needing `f`. Below 60×24, every screen now shows the too-small notice, not only the Tape. Flow, Time and Cost keep every panel they had before at 24 rows and up.
- osi's screen `1` is now the Signal, replacing Time: the token trace (one column per 100 ms, sent above a fixed axis and received below, derived from history's own usual largest step the same way the Tape's bar unit is), step rows under the axis for every top-level entry that has started, a Now pane (the running leaves and their slot, a pass waiting for one, the active loop's own progress, the last burst and the next prompt in plan order) and Readings (sent, received, their ratio, the largest column, the single largest finished prompt, and how long since the last burst). `←`/`→` scrub a cursor along the axis (drawn distinctly from the Now sweep, and moving which column Readings' own Peak, Largest and Quiet read up to) and turn follow off, `n` returns it to Now, `+`/`-` zoom the column width from 50 ms to 1 s, and `⏎` opens the step under the cursor full-screen in its own plainer view. A run longer than the pane is wide scrolls to keep the cursor on screen. At 120 columns and 30 rows and up the trace sits above the Now pane and Readings side by side; at 80-119 columns, or fewer rows at full width, Readings drops and the Now pane keeps only the running rows; below 80 columns Signal isn't offered. Flow and Cost (screens `2`-`3`) keep today's rendering and chip names until their own parts of the design land.
- osi's Flow screen (`2`) is now the rail, replacing the tree: stations run left to right in plan order, forking into lanes at a decision, a loop or a parallel `dynamic`, and rejoining. A decision forks into the taken branch and the untaken one's own ghost lane (`· <else-name>`/`not taken`) — a named `if` still reads its branch from `meta.branch`; an unnamed one, which writes no state node of its own, has its decision spliced in and inferred the same way the tree it replaces already did (including inside a named loop's own pass, and two unnamed `if`s sharing one host getting their own distinct paths), is selectable the same way a named one is, and joins the Story pane with the same branch and the reason it was inferred. A loop forks into one lane per pass, never per concurrency slot, the observed passes first and then an ahead lane per further pass the loop's own count promises (read from the plan itself before any pass has even started); a parallel `dynamic` forks into one lane per named child the same way, while a sequential one (`use`, a chain-flow `dynamic`, a `try` body with its own `finally`) inlines its own children as plain stations instead. Below 100 columns, or a loop four or more lanes wide, those lanes fold into one double-rail band; `+`/`-` open or fold the *selected* fork's own lanes three at a time, never every loop at once, and an open fork never shows more than three lanes at once either way. Selecting a pass, a station or a decision drives a Selected pane the same shape the Tape's own full-screen step view already has; a Story pane lists the run's own notable events, including a synthesized line for each loop starting. `←`/`→` scroll the rail and turn follow off; `↑`/`↓`/`j`/`k` move the selected pass, turning follow off the same way and back on once the selection lands back on the followed pass; `f` follows the running station; `⏎` opens the selection full-screen once something is actually selected. `Tab`, `z`, `v`, `s` and `l` are gone from the Flow; it keeps Cost's own key bar and panels unchanged until Cost's own part of this redesign. Below 100 columns, lanes fold and `↑↓ Lane`/`Following` drop from the key bar; under the three-pane threshold the Story pane drops too; below 80×24 the Flow isn't offered, the same floor the Signal already has.
- **Anthropic adapter defaults refreshed.** `default_model` is now
  `claude-sonnet-5` (was the stale `claude-sonnet-4-20250514`), and backend
  detection reports the current model aliases. `OllamaAdapter.list_models()`
  now returns tag names (`list[str]`) over stdlib `urllib` and degrades to
  an empty list when the daemon is unreachable, instead of returning the raw
  `/api/tags` payload and raising.
- **Narrower reference-library ranges.** `pyyaml`, `jsonschema`,
  `jsonschema-specifications`, `referencing`, `chevron`, `python-dotenv`,
  `cel-python`, `lark`, `google-re2` and `pendulum` are now bounded to the
  minor release CI's conformance suite runs against
  (`electricity/scripts/generator-constraints.txt`), instead of an open
  `>=` range — so `pip install circuitry-cof` can no longer resolve a
  library version the suite never ran against.
- **One explicit CEL nesting-depth limit.** A CEL expression (an `if` or
  `while` condition, an `expect:`, the `cel` tool's expression) nested
  deeper than 32 levels is refused with "expression is nested too deeply
  (limit 32)" when it is compiled, before anything evaluates it.
  Parentheses, calls, list/map literals, member-access/index/method-call
  links, binary operators, `&&`/`||` links, prefix `!`/`-`, a ternary and a
  macro's argument each count a level. The limit, the count and the
  message are the same on cof and electricity, whatever the expression's
  shape or the Python version. This replaces cof's old limit (wherever
  CPython's recursion gave out) and electricity's per-shape caps. Because
  every link counts, a run of more than about 30 `&&`, `||` or other
  binary operators (`+`, `==`, ...) is refused too; write
  `x in [a, b, c, ...]` to test many alternatives instead of a long `||`
  chain. A long, flat list or map literal is unaffected: its elements
  don't nest, however many there are.
- **Lists and dicts render as JSON in every template.** A whole list or
  dict inserted by a template renders as JSON text, `["a", "b"]` /
  `{"k": 1}`, instead of Python's repr (`['a', 'b']` / `{'k': 1}`), on cof
  and electricity; nested booleans and nulls follow JSON (`true`, `null`).
  An empty list or dict renders `[]`/`{}` instead of an empty string.
  `{{x}}` still HTML-escapes it where the template escapes; use `{{{x}}}`
  to insert it unescaped. Sections over a list or dict are unchanged.
- **A reflector's `prime_template` renders with Mustache**, not
  `str.format`: write `{{goal}}`, `{{context}}` and `{{max_effects}}`, not
  `{goal}`/`{context}`/`{max_effects}` — the old single-brace form is
  refused at check and compile, naming the fix. A reflector's generated
  plan runs as the model wrote it, never dumped to YAML and reparsed, and
  its `orchestration_sha256` is the sha256 of the plan's canonical JSON
  text, not of any YAML text — sorted by each key's own JSON text (so a
  plan with mixed key types, e.g. a YAML 1.1 `on:` key read as the bool
  `True` beside a string key, still hashes instead of raising). A plan
  that fails to parse as YAML at all now fails the reflector's own
  iteration directly (`parse_failed: ...`, no `generated` child node),
  instead of reaching `use(inline)`'s own validation error.
- **`uniqueItems` compares every pair**, by real JSON equality (numbers by
  value, a boolean never equal to a number, `NaN` never equal to anything,
  deep structural equality for arrays/objects) — never `jsonschema`'s own
  sort-then-compare-neighbours, which can miss a real duplicate a
  merely-tied-but-unequal element separates. The same rule on both `cof`
  and electricity.
- **A `multipleOf` that isn't a number greater than zero** — including
  `NaN`/`Infinity`, which used to pass `jsonschema`'s own metaschema entry
  for it — now makes the schema invalid, checked when the document is
  checked and compiled, wherever one is embedded (a `prompt` effect's
  `schema:`, the `cel` tool's `params.schema`, the `agent` tool's
  `params.result_schema`), with one shared message on both engines.
- **A `$ref` chain is capped at 200 consecutive resolutions** at one
  instance location, on both engines, replacing reliance on Python's own
  variable `RecursionError` threshold (which depends on the call stack's
  own depth, and even on whether a CEL expression has compiled yet in the
  same process) and electricity's own, much larger structural-recursion
  budget. A chain past the cap, or a genuine two-schema `$ref` cycle
  (even one reached only through `allOf`/`anyOf`/`oneOf`/`not`/`if`/
  `then`/`else`/`dependentSchemas`, never a bare `$ref`-to-`$ref` hop),
  fails with one shared message, never a `RecursionError` or a stack
  overflow; a recursive schema that descends into the instance (a tree, a
  list of lists) is unaffected.
- **`cof check` sorts schema errors by `(path, message)`**, not
  `str(err)`, in every place document schema errors are listed — `cof
  check`, a run's own refusal text, an inline `use` child's own
  validation, and the TUI's validate view — on both engines. The path
  itself sorts element by element: a genuine array index numerically
  (`effects[2]` before `effects[10]`), a mapping key — including one
  that merely looks numeric, like a float/bool/date YAML key — by its
  own text.
- **A non-string mapping key in an error's path** (a float/bool/null/date
  YAML key) now renders as the key's own text instead of crashing the
  whole check with `jsonschema`'s own `TypeError`; every other error in
  the same document is still listed. A literal `null` key no longer
  collapses silently either — `jsonschema`'s own `descend` uses `None`
  as its own sentinel for “no path segment,” which used to collide with
  a document key that IS `None`.
- **A `prompt` effect's `schema:` that isn't a well-formed JSON Schema at
  all** (not only a `multipleOf`/`$ref`-chain corner above) is refused
  when the document is compiled, before any model request — previously
  only caught once a reply actually needed validating. The `agent`
  tool's own `params.result_schema` gets the same compile-time check,
  alongside the `cel` tool's `params.schema` and a prompt's `schema:`.
- **The `http` tool, every curl-based adapter and tool (`ollama`,
  `openai`, the OpenAI-compatible family, `anthropic`, `replicate`,
  `watsonx`, `web_search`, `weather`, `comfyui`'s JSON calls), the
  `cyberdiner` adapter, and `systemone` (for a non-loopback `base_url`)
  now decide a proxy themselves**, one rule on both cof and electricity,
  never curl's or urllib's own environment reading: an `http://` URL
  uses `http_proxy`, lowercase only (uppercase `HTTP_PROXY` is never
  read); an `https://` URL uses `https_proxy`, then `HTTPS_PROXY`;
  either falls back to `all_proxy`, then `ALL_PROXY`. `no_proxy` (then
  `NO_PROXY`) is a comma-separated list; `*` bypasses everything, a
  named entry matches a host exactly or as a domain suffix (a leading
  dot is optional), an IP entry matches only that exact IP (never by
  suffix; a bracketed IPv6 entry, `[::1]:8080`, is not supported
  either way), and a `host:port` entry (the host part not itself an
  IP) matches only that host on that exact port — a URL naming no port
  of its own still has one implicitly (80 for `http://`, 443 for
  `https://`), so `example.com:443` matches a portless
  `https://example.com/`. A proxy value with no
  `scheme://` prefix means `http://`; a proxy value naming no port (or
  an empty one) uses port 80 explicitly, never curl's own default of
  1080; userinfo in it, percent-decoded, becomes `Basic` proxy
  authentication whenever a user is present, an empty password
  included; any other proxy scheme is refused. `systemone` never
  proxies a loopback `base_url` at all (its own rule, documented
  separately from the proxy rule above, since it always talks to a
  local service).
  Neither engine reads macOS's (or any OS's) own system proxy settings.
  A proxy that can't be used (an unsupported scheme, an invalid port)
  is refused outright, on every surface and on both engines — never
  silently sent direct instead. A redirect never carries a proxy's own
  credentials onto a hop that isn't proxied.
- **`Retry-After` is parsed per RFC 9110 §10.2.3**, everywhere either
  engine reads it (the `http` tool's own retries, and every adapter's):
  all-ASCII-digits means that many seconds; otherwise it is parsed as a
  *strict* HTTP-date (exactly IMF-fixdate, the obsolete RFC 850 form, or
  asctime, each matched by its own grammar rather than a looser parser
  that would accept more — a missing or different time zone is
  rejected, not guessed at), and the wait is that date minus now, at
  least 0. A sign, a fraction, `inf`/`nan`, whitespace inside, or an
  unparseable date is ignored, and the ordinary exponential backoff
  applies instead — never "wait forever" or a crashed effect (a
  309-or-more-digit value no longer raises `OverflowError` either). The
  usual 60-second backoff cap still applies.
- **A port is parsed strictly wherever a URL is parsed** — the `http`
  tool's own `url`, an adapter's `base_url`, a proxy value — on both
  engines: after the host (or after `]` for an IPv6 literal) comes `:`
  and one or more ASCII digits, 1-65535; an empty port means the
  scheme's own default. Anything else (`+9`, `0_9`, ` 9`, `0`, `65536`,
  non-digits) is refused before any request, naming the URL with any
  userinfo removed.
- **The `http` tool refuses a scheme other than `http`/`https`** —
  before any I/O and before touching any local file, on both engines; a
  curl-based adapter's `base_url` gets the same refusal, since curl
  would otherwise attempt it (a `file://` URL, read as a local file,
  was the sharpest edge here). A redirect target the effect's
  `redirects` setting would actually follow gets the identical refusal,
  whatever its scheme (`file:`, `data:`, not only `ftp:`); one that
  `redirects: never`/`strip_auth` would refuse anyway is refused on
  that mode's own terms instead, never reaching this check.
- **A URL or proxy value containing an ASCII control character or
  whitespace is refused before any I/O**, with one message on both
  engines — the `http` tool's own `url`, an adapter's `base_url`, and a
  proxy value alike.
- **Error text names a URL without its credentials**, on both engines:
  the `http` tool's errors, every adapter's errors and preflight `host:`
  lines, and `cyberdiner`'s, `systemone`'s and `surrealdb`'s errors
  remove any userinfo from the URL they name and mask credential-like
  query values. When an `@` appears after the host, the text names only
  the part after the last `@`.
- **Runtime config keys starting with `_` can't come from user input.**
  Every such key is dropped from a run's merged `runtime:` config (the
  user config, the project config, a profile, a document's `runtime:`
  block, trusted documents included, and `-e`) before Circuitry installs
  its own internal values (`_use_call_stack`, `_decomposition_depth`,
  `_decomposition_planner_path`, `_orchestration_dir`, `_capability_allow`,
  `_library_pins`, ...). A configuration or document can no longer change
  Circuitry's own bookkeeping this way: the `use` cycle check,
  decomposition's depth and planner, or the recorded `use: ref:` pins.
- **Bare sibling references resolve the same way in every container.** A
  bare `{{first.value}}` now resolves at the document root, inside a
  `dynamic` (chain or tree), inside a `use` child's root, in `finally:`,
  and inside a reflector's or a decomposition plan's own root — exactly as
  the dotted `{{prime.first.value}}` form already did at that point: live,
  after `resume: restart`, with saved/resumed state, and in a tree branch's
  snapshot. The scope chain is nearest container first; a loop binding,
  `iter`, `input`, `prime`, `runtime`, an ancestor dynamic's own self-alias
  and every other existing context key keep their meaning, and a loop
  body's/`if` branch's own sibling still shadows an outer name exactly as
  before. "The container's own effects" also includes an unnamed
  (transparent) `if`'s own branches and an unnamed loop's own body, at any
  depth through further unnamed nesting — they write straight into the
  enclosing container's namespace, so a bare reference to one of them
  resolves from anywhere in it, not only from inside the `if`/loop itself.
  `cof check`'s declared-input check no longer flags a bare reference that
  an effect in scope now shadows.

  A nested dynamic's own context is narrower than before this change, for
  every document, including one with no bare reference of its own: it no
  longer merges in the whole of its caller's state (every one of this
  dynamic's own siblings, flattened in as bare top-level names), only its
  own self-alias. A document that happens to rely on that old merge can
  render differently: a built-in key (`_run_id`, `_timestamp`) or a loop
  binding/`iter` inside a nested dynamic whose caller also has an effect or
  binding of that name now gets the built-in/binding's own value, where it
  used to read the caller's effect instead; a bare `{{value}}`/`{{meta...}}`
  inside a nested dynamic no longer reads the *caller* node's own `value`/
  `meta` fields; and a leftover key in the caller's own namespace (from
  `--state`/a resume) that isn't a current effect name is no longer visible
  there at all. The dotted `prime.*` path was never affected either way.
- **`--pretty` keeps the same key order as `json.dumps(sort_keys=True)`
  wherever that already worked** — an all-string dict by text, an all-int
  (or other all-numeric, bools included) dict numerically, exactly as
  before. Only when a dict mixes key types `<` can't compare (a YAML 1.1
  `on:` key read as the bool `True` beside a string key) does it fall back
  to each key's own JSON text, then its type (bool, int, float, null,
  str) as a tiebreak for two keys with the same text — the same order the
  canonical-digest helper already used — instead of raising `TypeError`
  the way a plain `json.dumps(sort_keys=True)` does. A key of a type JSON
  can't write at all (a YAML 1.1 date) still fails, with the same
  `TypeError` `--out` already raises for it, never a `KeyError`.
- **idea-farm — focus adherence enforced and near-duplicate detection
  strengthened.** An owner review of ~160 banked ideas found runs ignoring
  their assigned focus and regressing to generic business-process templates
  ("world-building and fiction series" → "Retirement Savings Forecast"),
  which also defeated the farm's sharded dedupe: the same generic idea landed
  under several foci. `idea_generator.yml` now requires every focused prompt
  to name the domain's own artifacts and actors and to reject cross-domain
  office templates, and `farm.py` re-checks on harvest. The check targets
  that template regression rather than topical purity — downstream intake
  reclassifies domain itself, and a strict token-overlap rule was measured to
  reject legitimate on-focus ideas — so a line is dropped only when it is
  both off-focus *and* a match for a known office template not native to the
  run's focus (`focus_rejects`); merely off-focus lines are banked and
  counted as `off_focus` so adherence stays measurable. `FOCUS_CHECK` selects
  `template` (default), `strict` or `off`.
- **idea-farm — duplicate detection now survives a differing tail.**
  Duplicates were an exact normalized-title match, which missed "Drafting and
  tracking team meeting summaries" vs "Drafting and Tracking Meeting
  Summaries". The new `IdeaIndex` keeps that exact key as a fast path and
  adds a global Jaccard similarity check over two windows — the title, and
  the first `DUP_LEAD_WORDS` (default `8`) content words of the full line —
  taking the better score. The lead window covers the failure a 469-idea QA
  pass found dominant: pairs differing only in their trailing clause, which
  the title key folds together when the line carries a separator and misses
  entirely when it does not. `title_of` also recognises en-dashes, horizontal
  bars, double hyphens and substantial colon heads now. Both checks are
  pure-python token sets — no new dependencies. The state file format and
  `DATA_DIR` layout are unchanged, so an existing corpus resumes as-is under
  the stricter key.
- **idea-farm — `qa_corpus.py` corpus quality report.** Reports total vs
  effective-unique ideas, per-focus adherence, generic-template regressions,
  per-shape distribution with within-shape effective uniqueness, the number
  of near-dup clusters spanning two or more shapes (shape hints re-skinning
  rather than generating), and the top near-duplicate clusters over
  `DATA_DIR/all_ideas.jsonl`. Records banked before the `shape` field existed
  count as `default`. Read-only: `--dedupe` writes `all_ideas.cleaned.jsonl`
  beside the master and never modifies it. Runs at farm boot when
  `QA_ON_BOOT=1`.
- **Breaking: orchestration state now has exactly three root namespaces — `input`, `prime`, `runtime` — and old spellings are hard errors, not deprecation warnings.** `input` holds caller-supplied values (CLI `-e`/`--state`, profile `inputs`, `use.inputs`, REST/scheduler `state` payloads, TUI launch forms); `prime` holds effect outputs; `runtime` holds framework metadata. Outside CEL, paths are root-relative (`input.items`, `prime.x.value`); inside CEL, `state` binds to the root (`state.input.items`). Three shapes that used to resolve now fail `cof check`/`validate()` before a run ever dispatches: a loop `each.in` not rooted at `input.`/`prime.`/`runtime.` (bare keys and `state.`-prefixed spellings both error, with the fix-it spelled out); a CEL `state.<key>` where `<key>` isn't one of the three namespaces; and a bare `{{name}}` template ref to a name the document's own `interface.inputs` declares (undeclared bare keys — loop `as` vars, `_loop_index`, sibling shorthand — stay legal). Every caller-state entry point auto-wraps bare root keys under `input` at its own choke point — `runtime_shim._load_state`, persistence hydrate (lift-on-hydrate, logged once), profile `inputs` merge, `use.inputs` child state, and the REST/scheduler `state` payload — so callers on the old bare-key spelling keep working without edits; only orchestration YAML authored against the old grammar needs migrating (`{{name}}` → `{{input.name}}`, `each.in: name` → `each.in: input.name`). A loop whose `each.in` resolves to nothing (missing key, wrong type) now terminates with `collection_unresolved` instead of silently running zero iterations under the `collection_exhausted` reason a genuinely empty list gets.
- A model-mode `expect:` check's own tokens and cost, on a `tool` or `use` effect, now count toward `runtime.last_run.totals` and that effect's own `--events` `end` line, for every attempt that ran one, retried ones included — so a document with model-mode `expect:` checks reports a higher total than before. A parent `dynamic`'s own token sum counts them the same way.
- **One documented spelling per construct, every spelling still accepted.**
  The DSL surface is canonicalized ahead of corpus generation: `if` (not
  `conditional`), `chain`/`tree` (not `chain_of_thought`/`cot`/
  `tree_of_thought`/`tot`), and one shape for output declarations. The parser
  is unchanged in what it accepts — no orchestration that validated before
  fails now — but the schema descriptions, README, the wizard
  prime, the orchestration reference, and the curation library all teach
  exactly one form, with deprecated spellings confined to a single
  "also accepted" note per construct.
- **`use.outputs` and `interface.outputs` now take the same shape.** The
  canonical form in both is an object — `summary: {path: prime.summarize.value,
  type: string}` — and the bare-path string shorthand
  (`summary: prime.summarize.value`) is now accepted in both as well, where it
  used to be `use`-only. Previously the two blocks required different syntaxes
  for the same idea, which was the single largest source of authoring errors.
  Both forms normalize to the same `name → path` mapping, and an output that
  is neither now fails with a message naming both accepted forms.
- **Top-level `version` is defined.** It is an optional free-form version
  string for the orchestration document itself (`"1.2.0"`), for the author's
  own tracking — not a schema version, not a feature gate. The runtime reads
  it and ignores it. Numbers are still accepted for back-compat.
- **An orchestration's `description:`, and a top-level `label:` refused.** A
  top-level `description:` is plain text saying what the orchestration does;
  it changes nothing about a run. A top-level `label:`, in any case, is refused when
  the document loads, on `cof` and `electricity` alike, with `top level: key
  'label' is now 'name' — use name: instead.`; an effect's own `label:` is
  unchanged. A `name:` or `description:` that isn't a string is refused at
  load, naming the key.
- **The wizard teaches today's language, and `cof gen` drafts through it.**
  The authoring prime the wizard and the decomposition planner carry
  (`WIZARD_PRIME_V1`) lists every top-level key (`name:` as a template,
  `description:`, `prompts:`, `finally:`), the keys every effect shares
  (`label:`, `retries`, `expect:` in both modes), the whole CEL language,
  reserved names, integer inputs, input `default:`, and the built-in tool
  providers: twenty common ones with their main params, and the names of the
  rest. Its example model id is current. The wizard's and the planner's `done`
  gates are one `cel` tool step each, and the wizard takes a new boolean input,
  `always_draft`, that drafts without asking a question.
  `cof gen` runs one wizard turn with `always_draft: true`: it drafts,
  validates the draft and repairs it. A draft that validates is written (for
  `--format yaml` as the wizard returned it, comments kept; `json` and `toon`
  convert it), and `gen` prints the path with the wizard's message, which
  names the assumptions it drafted on. A draft that still fails prints the
  validator's errors, exits 1 and writes nothing.
  Under an `enabled_tools` allowlist the decomposition planner needs `cel`,
  `json` and `validate_yaml`, and the wizard — `cof wizard`, `cof gen` and the
  TUI's Chat view — needs `cel` and `validate_yaml`.
- **The curation library's `learn/` files show today's way of writing each construct.** `learn/cel_showcase`'s branches are `yield`s, so it runs with no model. `learn/conditional` branches on an input with `mode: cel` and asks a model a yes/no question with `mode: model`. `learn/reflector` takes its goal as an input, through a `yield` named `goal`, and shows `max_iterations`. `learn/loop` shows `collect`, a `mode: cel` `while` loop on `state.iter.count` and a per-pass `label:`. `learn/surrealdb_roundtrip` checks its round trip with one `cel` step and passes its inputs to the tool with `{from: ...}`. Every `learn/` file has a top-level `name:` and `description:`, and each manifest entry has `when_to_use`, `outputs` and an `example`.
- **The curation library's `patterns/` files pass values to `use` children by reference and read the outputs the children's interfaces declare.** A `{{…}}` template HTML-escapes a `use` input, so `patterns/classify_then_route` passes the query with `{from: input.query}`, `patterns/critique_refine_loop` passes each pass's text and the critique with `{from: …}` (the critique `as: json`), and `patterns/parallel_then_judge` passes the collected candidates with `{from: prime.variants.collected.value, as: json}`; none repeats an output in its own `outputs:`, so `parallel_then_judge`'s pick is at `prime.pick.value.choice` (read `prime.pick.value.choice.index`, not `prime.pick.value.index`) and `critique_refine_loop`'s critique at `prime.review.iter_<N>.critique_step.value.critique`. `classify_then_route` asks the user to rephrase when the classification's confidence is below 0.5. `critique_refine_loop` asks for a critique again (`expect:` with `retries:`) when it scores the text below 8 and lists no issue, and its `final` is a `yield`. Each `patterns/` file has a top-level `name:` and `description:`, and each manifest entry has `when_to_use`, `outputs` and an `example`. The composition chapter of the guidebook passes the critique's issues to `refine` with `{from: …, as: json}`.
- **The library's utilities and recipes say what they do and run as written.** `utilities/summarize` asks for 20 words and `utilities/decompose` for at most 5 subtasks when the caller leaves the number out, instead of rendering a blank. `utilities/critique`'s schema asks for an integer score, as its prompt does, and asks again, up to three times in all, when a reply fails that schema (a score of 7.5). The header comments of `utilities/judge` and `utilities/refine` give their inputs the types their interfaces declare. `agents/agent_loop` checks the model's arguments with one `cel` tool step instead of an `if` whose branches each set a literal, and the step writes `prime.args_ok.value`. Every utility and `agents/agent_loop` has a top-level `name:` and `description:`. The `use` rule's example passes `utilities/summarize` only the inputs it declares. `recipes/research_brief` defaults `audience` to "informed general reader" and takes an optional `sources` list of URLs: it fetches each with the `http` tool in a parallel loop (an `expect:` on the 200 status, with `retries`), passes each URL as written (a query string's `&` is not HTML-escaped), skips a source that still fails, grounds every answer in the pages that arrived and cites their URLs; with no page it answers from the model's own knowledge and the brief says so. `recipes/code_review` counts the diff's added and removed lines with the `regex` tool (`mode: findall`) and the `cel` tool's `size()` instead of a model pass, and one structured-output prompt reviews the diff with those counts. `recipes/meeting_notes` gets the attendees, decisions and action items from one prompt that runs in parallel with the summary, with no model call that only copies values, so its interface outputs are now at `prime.parse.summary.value.summary` and `prime.parse.notes.value.{attendees,decisions,action_items}`. `recipes/comic_strip` computes its panel size with the `cel` tool, renders each panel from its own lead character's reference sheet instead of always the first character's, uses ffmpeg's default font instead of a macOS-only one, names no commercial product, and keeps its intermediate images in a `work/` directory that a `finally:` removes when the run ends. Every recipe has a top-level `name:` and `description:`, and the manifest's `recipes/research_brief` example is a complete command.
- **Preflight says where an optional prompt falls back.** When an adapter is unavailable and a prompt that uses it has `on_error: skip`/`continue`, the warning names the adapter of that prompt's next attempt that preflight did not report unavailable (its `provider:` is tried first, then the run's own adapter, then its `provider_fallbacks`): `adapter 'anthropic' unavailable; effects ['headline'] will fall back to 'scripted' (missing ['env:ANTHROPIC_API_KEY'])`. A prompt with no such attempt left says `will skip`, and one warning names both groups when an adapter has prompts of each kind. `cof` and `electricity` word it the same. Preflight checks the adapters a document names; the config's `default_adapter` and `--adapter` count as available.
- **A model-mode `if`/`while`/`expect:` template renders `{{x}}` like prompt
  text.** The question it asks the model is prompt text, so `{{x}}` inserts
  its value without HTML-escaping, on cof and on electricity: an input such
  as `drop "users" & <logs>` reaches the model as written, with no need for
  `{{{x}}}`. Tool `params`/`prompt`, `params_json`, a `use` effect's
  `inputs`/`inline` and an asset's `ref` still HTML-escape `{{x}}`. The
  library's `learn/conditional` and `patterns/critique_refine_loop` write
  `{{x}}` in their model conditions.
- **An adapter a prompt only reaches as a spare warns, it doesn't block.** When a prompt reaches an unavailable adapter only after an attempt on an adapter preflight did not report unavailable (a `provider_fallbacks` entry behind a ready `adapter:`, say), that adapter is a spare for the prompt: it never makes the adapter required, whatever the prompt's `on_error`, so `cof check` and `cof run` pass, and the warning lists the prompt as losing a fallback: `adapter 'openai' unavailable; effects ['headline'] lose it as a fallback (missing ['env:OPENAI_API_KEY'])`. In one warning that group comes after the `will fall back to …` and `will skip` groups, joined with `; `. An unavailable adapter that is a prompt's first attempt, or comes after only unavailable attempts, is a dependency of that prompt. `cof` and `electricity` word it the same.
- **The Flow names each step in full.** A Flow station is as wide as its whole name
  when the level's row has room for every station; short of room, only the longest
  names are cut, with `⋯`, as far as the row needs, never below ten cells. A
  station's second and third rows stay under its own name. A finished `use`,
  `dynamic` or `try` station shows how long it took, and its tokens when it has
  any, like a finished tool or prompt station.
- **osi: the Flow shows the run's phases on one track and opens the running one below it.** Every phase keeps its whole name, with its time and tokens under it, and the track wraps instead of running off the edge. Following stays at the run's own level. Below the track the running phase has a row for each lane and each call, saying what it is doing; parallel sections open downward instead of into a sideways band. (#941)
- A step that fails because its process exited non-zero now records that exit code in `meta.exit_code`, and in the
  `meta.attempts` entry of each attempt that failed that way, on `cof` and `electricity`. Before, the code was only in
  the text of `meta.error` and `meta.exit_code` was `null`. The error text is unchanged, and `meta.stdout` and
  `meta.stderr` of such a step are still `null`. A step that times out, can't find its binary or is cancelled keeps
  `meta.exit_code: null`. (#963)
- **osi: the status line names a step by its items.** The newest finished step is named by its phase, the repository, file or other item each loop is at, and itself: `build › repo-a › edit_files › src/orders/mapper.cs › edit finished`. `iter_5` never appears there; a pass with neither a label nor an item to name it is `pass 6`. When the line is too narrow the middle of the name becomes `⋯`, so the last item and the step's own name stay; an item still too long loses its folders (`⋯/mapper.cs`), and the line never runs past the edge. (#956)
- **osi: the Flow says how long each phase usually takes.** The running phase reads `of ~46s` under its time. A waiting one shows its usual time, and `runs 4 of 10` when it doesn't have work in every run. When a single call is running, a table below it lists the phases ahead with their usual time, range and description. An agent running alone also shows its last words and its latest tool calls. An agent whose session has gone quiet says for how long. (#941)
- **osi: a finished phase on the Flow shows what failed, warned and was decided in it.** Below its station hang the steps that failed, in the warning colour when the run carried on, the messages of its warnings, the `if`s that took `else`, and a count of the ones that took `then`. They fold away when the running calls need the rows. (#941)
- **osi: `t` on the Flow shows the run against time.** Every phase has a line with its span, and marks where a decision was made, a step failed or a warning was reported; the ones that matter are named beside it. Calls that ran side by side have bars below their phase, sharing a row where they fit. `t` again goes back to the stations. (#941)
- **osi:** the Tape is the record of the whole run (#956). It lists every phase that has started, with the Flow's
  times and what its calls used and cost, and under each phase the steps that took the time and everything that
  failed, as far as there is room; `enter` on a phase opens or folds its steps. Tokens and cost are columns of
  numbers instead of a bar, a terminal of 150 columns or more also shows what each step came to, and one `ahead` line
  names the phases still to come. Previews of what running prompts write are off until `p`.
  Nothing is counted as ahead once a run has ended (#954).
- `osi`'s Signal shows where a run's tokens go: input per minute over the whole run, with cached input told apart, and a ledger of its phases with their tokens, share, usual, cost and calls, then what was spent and what is still ahead. `↑↓` selects a row and `enter` folds a phase or opens a step. It replaces the token trace, with its zoom and scrubbing. (#956)
- **osi: the Store (`3`) shows what the run has stored.** It lists every value by phase and step, with when it was written and its size, and shows the selected one whole with what wrote it and the reference a document uses for it; `y` copies that reference. While osi follows, the newest value is always the one shown. The area diagram of tokens is gone from this screen; the Signal shows where the tokens went. (#956)
- **osi: `osi` alone opens Runs, one screen for every run (preview).** It takes
  the place of the Select screen and the All tiles, and opens with one run
  going too, or none. Running runs come first, each with its phases, what it
  is doing, its tokens and cost against the usual, and when it will end. A
  finished run stays, also after osi is closed and opened again, until `x`
  dismisses it (`X` for all of them); earlier runs from the history are listed
  below. `enter` opens a run on its Flow and `esc` comes back.
- **osi: the Flow fits a terminal of 80×24.** Below 100 columns the track is one glyph for each phase, with the running phase's place, name, time and usual time beside it, and the phases still waiting share the row below, those without room counted. Decisions and `▾ Now` are left out and a lane shows its running step only, so the running calls get the rows. The Totals row leaves out the cached share, the phases that may still run and `Effects`. (#941)
- **osi: the Tape's detail pane reads top to bottom as the step went.** A prompt has what it was sent, then its reply, both whole and in their own lines, and while it runs the pane follows the end of the reply. An agent's pane has its latest calls, with a row counting the earlier ones, and its cost reads `≥` until it finishes. A tool's output keeps its own lines. A selected phase shows its time against its usual time and range, how many of the past runs it did work in, its tokens, cost and description, also when the phase is one call. Once the run has ended, its pane lists every handled failure.
- **osi: the Store lists the run's files and calls out, and searches.** Files has each file the agents wrote or edited, with its last write and the step that made it; Calls Out has each HTTP, database and MCP call with its address, its status and, once selected, the request and the reply. `/` keeps only the entries whose key or value has a text. On a small terminal the finished phases, the other lanes and the earlier steps fold into one row each, so the running step's values stay in view. (#956)
- **osi: the Tape shows the tool calls of an agent that runs alone.** While an agent is the only call running, its row is in the record with its turn and context, and its finished tool calls are under it, each with its time and what the agent said before it. Reads and searches that follow each other share one row, the last eight rows show, and a row above them counts the earlier calls. The call it is in is the Now row.
- **osi: a run opens on its Flow.** `osi doc.yml`, `osi watch` and `enter` on Runs all show the run's phases and what runs in them first; `0` shows the Tape. In a terminal narrower than 80 columns osi shows the Tape and `0`-`3` do nothing; once the terminal is wide enough, the screen you had chosen shows again, or the Flow, on a finished run too. In a run opened from Runs, `esc` inside a phase goes one level out, and back to Runs from the run's own level. (#956)
- **osi: the Signal lists the run's biggest calls, and its chart has a cursor and a zoom.** On a terminal of 40 rows or more, a pane under the ledger has the calls by tokens, each with its turns, context, cost and cached share; below 40 rows it takes the ledger's place. A loop's prompts share one row and open below it where there is room, and the calls under 1% share the last row. `tab` goes to the calls and back, and `enter` opens the selected one. `←` and `→` move a cursor along the chart, which shows that column's time and input per minute; `Home` goes to the run's start, and `n` or `End` back to now. `+` and `-` zoom from the whole run to 50 ms per column.
- **osi: `t` on Runs shows the runs on one clock (preview).** Every running
  and finished run is a row of its phases against one time axis: what has run,
  what is ahead at its usual time, and the time it will end, with a line at
  now through all of them. Under each run is its input per minute, and below
  them the input of all runs together with its peak. `←→` scroll, `+` and `-`
  zoom, and `t` again shows the blocks. (#956)

### Deprecated

- **`use` effect — `orchestration:` field.** Compiles with a `DeprecationWarning`; will be removed in a future release. Migrate to `ref:` (for curation library entries) or `path:` (for filesystem paths).
- **`if.threshold` is deprecated.** The built-in `if` evaluator reads a categorical yes/no, which has no calibrated confidence to cut at a threshold, so the field has never changed run behavior. It stays schema-valid and is still recorded on `meta.threshold`, but `cof check` now warns that it has no effect, and the docs and the reflector's planning prime no longer advertise it.
- **`runtime.adapters.litellm.timeout` is deprecated.** Use `runtime.adapters.litellm.timeout_seconds`, the same spelling every other adapter's config uses — `timeout` is still read as an alias (now honoured on every dispatch, not just a direct caller's default) and logs a warning.

### Removed

- `src/circuitry/bundled/orchestrations/` — content moved to `src/circuitry/curation/<category>/` and renamed (e.g. `_prompt.yml` → `learn/prompt.yml`, `orchestration_improver.yml` → `agents/improver.yml`).
- Top-level `orchestrations/` mirror — was kept in sync with `bundled/orchestrations/` by `scripts/sync-bundled`. Both removed.
- `scripts/sync-bundled` — obsolete now that `curation/` is the single source of truth (referenced directly via `pyproject.toml` package-data).
- `_image.yml` — the legacy `prompt_type: image` example. The compiler has rejected `prompt_type: image` since the tool plugin migration; use `tool` with `provider: comfyui`.
- **Repo cleanup.** Removed the internal `_bmad/`/`_bmad-output/`/`.codex/` BMad workspace and its `.claude/commands/bmad-*.md` prompts, scratch top-level files (`input.json`, `my_orchestration.yml`, `orchestration-ideas.txt`, `config.example.json`, `requirements.txt`, `requirements.lock.txt`), the pre-`cof` `scripts/` wrappers, and stale docs (Notion exports, BMad scan outputs, `docs/development-guide.md`, `docs/perceptron-boundary.md`, and the now-landed `docs/plans/`). No behavior changes.
- **Mustache partials (`{{> name}}`) are no longer part of the template language.** A partial tag would have read `name.mustache` from the process's working directory (chevron's default) — a file read an orchestration never declared. `cof check` now rejects any `{{> name}}` tag as a malformed template, naming the field and the tag; one that only reaches a run anyway (a generated reflector/decompose plan, a `use: inline` child) fails the render under the effect's `on_error` instead, and never touches the file system (#354).
- **The curation library drops what no longer earns its place, and its overlaps are one file.** `patterns/all_primitives`, `agents/improver`, `agents/improver_judge` and `recipes/article_summarizer` are gone: `agents/wizard` revises a draft and checks it with a validator, and `utilities/summarize` does what the recipe did. `learn/dynamic_chain` and `learn/dynamic_tree` are now one `learn/dynamic`, which also shows a `finally:` block. `utilities/route` is folded into `utilities/classify`, whose `labels` now take plain strings or `{label, description}` objects. `learn/optional_inference` is gone from the library; its lesson, an `on_error: skip` prompt making its adapter optional at preflight, is a snippet in the guidebook's errors chapter. The library README's category table lists every file again, and a test keeps it that way.
- **`agents/meta_orchestrator` is removed from the bundled library.** It
  cannot be run (`cof run agents/meta_orchestrator`) or used by
  `use: {ref: agents/meta_orchestrator}`; `cof gen` drafts through
  `agents/wizard` (see Changed).
- **The authoring rules.** `src/circuitry/bundled/rules/*.yml`, the
  `circuitry.rules` loader and the orchestration reference's "LLM Authoring
  Rules" section are removed; no command gives them to a model. The wizard's
  prime, `WIZARD_PRIME_V1` in `core/primes.py`, is what `cof wizard` and
  `cof gen` give a model, and the body of `docs/orchestration-reference.md`
  describes the language for people. A test checks that every property in
  `orchestration.schema.json` is documented in the reference.
- **osi: the Flow screen has no `+`/`-` keys.** Every running lane has a row of its own below the track while there is room. On the Signal screen the two keys zoom. (#941)

### Security

- **Tool effects redact rendered params before they land in state.** A tool
  effect's `meta.params_rendered` — the Mustache-rendered (and, since #205,
  `params_json`-merged) params actually sent to the plugin — is now passed
  through `cli.redaction.redact()` before being written to the run record, so
  a credential-like key (`api_key`, `token`, `password`, a header named
  `Authorization`, a URL with userinfo, …) is masked in `--out`, the
  `--live-state` mirror, persisted snapshots and runtime-plugin exports. The
  plugin itself still receives the unredacted value — only the stored copy
  is masked.
- **Allowlists now guard everything a run builds, not just the top-level document.** `enabled_tools` / `enabled_adapters` used to be checked against the top document's text only, so a `use` child (`path:`, `ref:`, `inline:`), a reflector or decomposition plan, `--adapter`, the config's `default_adapter` and a profile's `provider` override all ran unchecked, and `--service-profile` dropped all three allowlists (and `environment`). `cof check` now follows `use` children statically; at run time each child is checked as it loads and every adapter and tool is checked as it is built. A project config discovered in the working directory may narrow a global allowlist but no longer widen or re-open it (`--config` / `CIRCUITRY_CONFIG` files are trusted as written), and `cof run` / `cof check` / `cof doctor` print the config sources they resolved.
- **Curl-based adapters no longer echo their command line in error messages.** The Azure OpenAI adapter sent its API key via an `extra_headers` value, which the old masking (keyed on `api_key` alone) never covered, so a failed request leaked the raw key into `meta.error` / `meta.fallback_attempts` — and from there into `--out`, `--print`, `--live-state`, every persistence backend, and REST/MCP responses. Every curl-based adapter (`_openai_compat` and its ~20 consumers, `openai`, `anthropic`, `ollama`, `replicate`, `watsonx`) now reports the adapter, model, target URL (credential-free) and a parsed form of the provider's error body instead of the curl argv, with an `ollama pull` hint on a 404 from Ollama. `meta.error` and `meta.fallback_attempts[].error` are also passed through `redact()` before being stored in run state.
- **Orchestrations that reach `cof` indirectly can no longer set host-level
  runtime settings.** A document run by library name, `cof run-library`, MCP
  or the REST trigger now contributes only `runtime.complexity` and
  `runtime.state` from its own `runtime:` block (a file you run by path is
  trusted — see #283); any other key (`adapters`, `plugins`, `persistence`,
  `library`, `mcp`, ...) comes only from config.json and is ignored with a
  warning naming the key in `cof run` and `cof check`. Such a document's top-level
  `plugins:` list only loads modules config already lists in `plugins` or
  `enabled_plugins`. A host that runs only its own documents can trust every
  document with `trust_orchestration_runtime: true` in config.json or
  `CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME=1`. `cof run` and `cof run-library`
  now print run warnings on stderr, including for failed and piped runs.
- **A live, metered CyberDiner test can no longer run by accident.** `tests/integration/test_cyberdiner_live.py`'s `live` fixture previously treated `CYBERDINER_EXPO_URL`/`CYBERDINER_TOKEN` being set in the environment — for any reason — as consent to spend a real request against the production CyberDiner service, with no further confirmation. It now requires a third, distinct opt-in, `CIRCUITRY_LIVE_TESTS=1`, in addition to credentials; the documented `CIRCUITRY_RUN_INTEGRATION=1 pytest -m integration tests/integration/` command stays bounded to local/offline-reachable backends. See `CONTRIBUTING.md` and the module docstring for the full opt-in command.
- **Capability consent for a document that is not your own.** A
  `cof run-library`/`run_shared_orchestration` asset, a remote (refreshable,
  e.g. `github`) library source run by bare name, or any `use: ref:` child
  (reached from *any* document, trusted or not), now needs an explicit yes
  before its `shell`, `python_eval`, filesystem-write, or network tool
  effects run, the first time. `cof fetch` writing a file to disk, then a
  later `cof run ./that-file.yml`, stays a run by path and is never gated
  this way. Every bundled tool plugin is tagged with what it can do
  (`circuitry.plugins.capabilities.PLUGIN_CAPABILITIES`); before such a
  document runs, Circuitry works out statically which of the four
  capabilities its tool effects (and reachable `use` children) need, and an
  interactive `cof run`/`cof run-library` lists them and asks y/N. Anything
  else — MCP, REST, CI, no TTY — refuses outright, naming `cof trust
  <document>` (extended to accept a `.yml`/`.yaml` path, not just a project
  config) and a scripted/CI `--allow-capabilities shell,network,...` escape
  hatch that is never persisted. A yes is recorded by the document's own
  content digest in the same store `cof trust` keeps project-config trust in
  (`~/.config/circuitry/trusted.json`); an edited document asks again. A
  generated reflector/decomposition plan is held to the enclosing document's
  own consented capabilities, never its own prompt. A document named by path
  with no `use: ref:` is unaffected — naming it is still the decision to run
  it. See `docs/threat-model.md` §9.
- **A project config must be trusted before it applies.** A
  `circuitry.config.json` or `config.json` discovered in the working directory
  can set adapter endpoints, tool binaries and environments, MCP server
  commands, persistence targets and runtime plugins, and a cloned repository
  can ship one. It is now applied only after `cof trust`, which shows what the
  file sets, flags the host-sensitive settings and asks first (`--yes` to
  skip); trust is recorded in `~/.config/circuitry/trusted.json` as the file's
  resolved path and SHA-256, so any edit needs trusting again. An untrusted or
  changed file is skipped with one warning naming the file and the command to
  run; the run continues and exit codes do not change. `cof trust --list` and
  `cof untrust` manage entries, and `cof doctor` and the TUI Doctor/Settings
  views show the file's trust state. The global config and files named with
  `--config` or `CIRCUITRY_CONFIG` are always trusted, `cof init` trusts the
  file it writes, and `CIRCUITRY_TRUST_PROJECT_CONFIG=1` trusts every
  discovered file for CI and containers (see `docs/threat-model.md` for the
  risk). **Existing project configs are skipped until you run `cof trust` in
  their directory.**
- **Curl command lines no longer leak secrets or request bodies.** Every adapter and tool plugin that shells out to curl (openai, anthropic, ollama, the ~20 OpenAI-compatible providers, replicate, watsonx — including its IAM token exchange — comfyui, web_search, weather) now sends `-q` first (so a local `~/.curlrc` can't silently change behavior), the JSON request body on stdin instead of `-d` argv, and every header — including `Authorization`, `x-api-key`, and provider-specific credential headers — through an inherited pipe fd via `--config` rather than `-H`, so neither a secret nor a request body is ever on argv or in a curl failure message. (The target URL itself was still curl's final argument at the time — #314 later moved it onto the same `--config` channel as headers, so a credential a search API took as a query parameter, or `user:pass@` in a configured `base_url`, is no longer visible in `ps` either; `comfyui`'s one multipart image upload still names the local file path, not its contents, via `-F`.) Tool plugin failure messages (`web_search`, `comfyui`, `weather`) now go through the same shared `curl_failure_message` helper the LLM adapters already used (moved to `circuitry.curl_support` so both can import it), which masks credential-like query-string parameters (e.g. a search API key passed via `extra_params`) and strips userinfo from any URL embedded in the message.
- **replicate, watsonx and comfyui send their request body on stdin.** These adapters/plugins used to put the JSON payload directly on the curl command line (`-d`), which could fail outright on a large body (a base64 image can exceed Linux's 128 KiB-per-argument limit) and was visible in `ps` for the duration of the call. They now use `--data-binary @-` like the other curl-based adapters.
- **Shell allowlist host pin, REST trigger authentication, private setup files.**
  `shell`'s allowlist can now be pinned host-wide with
  `runtime.plugins.shell.allowed_commands` in config — when set, the effective
  allowlist is that pin intersected with a document's own `allowed_commands`
  (or the tiny default), so a *limited* document (library, `use` child,
  generated plan, REST, MCP) can only narrow it, never widen it past the pin;
  the pin is a ceiling even for a *trusted* document (named by path, or any
  document once the host sets `trust_orchestration_runtime`) — its own
  `allowed_commands` intersects with the pin rather than replacing it (#316).
  `allowed_commands` is honoured only from a document's literal,
  unrendered `params` block: a value that arrived via `params_json`, or a
  literal list with an unrendered Mustache tag in it, is now a hard error
  instead of silently accepted, closing a path for model-generated content to
  set its own allowlist. `RestTriggerService` now requires `auth_token` unless
  the embedder explicitly passes `allow_unauthenticated=True` — a falsy token
  used to mean no authentication check at all — and every request's
  `orchestration_path`/`out_path` must resolve inside a new
  `orchestration_root` (the service's working directory by default), refusing
  a path outside it before anything runs. `config=`, left unset, is now
  resolved the same way `cof run` would resolve one for a document under
  `orchestration_root` — global config, then a trusted project config
  discovered there, then environment variables — instead of a bare,
  allowlist-open `CircuitryConfig()`, so a host's allowlists and the new
  shell pin apply to REST runs too, and preflight (gated on a non-`None`
  config) always runs for a non-dry-run request. `cof setup` now writes `.env` and
  `config.json` mode `0600` in a `0700` config directory, tightening the mode
  of either file if it already existed looser; `cof doctor` warns on a
  group/world-readable secrets file.
- **`run_curl()` now sends the request URL off argv too.** The URL travels
  through the same `--config` channel as headers (`url = "..."`, escaped and
  checked for CR/LF/NUL the same way a header value is), so a query-string
  credential (e.g. a search API key in `extra_params`) or `user:pass@` in a
  configured `base_url` no longer shows up in `ps` while the request runs.
  Argv now carries no request data at all for any curl-based adapter or tool
  plugin that goes through `run_curl()`.
- **`runtime.plugins.shell.allowed_commands` is now a ceiling even for a
  *trusted* document.** The effective shell allowlist is always the host's
  pin intersected with the document's own list, never the document's list
  outright — including when the document sets `allowed_commands`, its
  `shell` block, or its whole `plugins` block to `null` or any other
  non-list/non-dict value, which previously dropped the pin instead of
  narrowing it. Closes the one gap #308 left open.
- **Capability consent (#275) now closes every surface, not just `cof
  run`.** A remote (refreshable, e.g. `github`) library source run by bare
  name resolved from the TUI's Library view ("run this entry" and the Runs
  view's replay of a stashed run) now carries the same whole-document
  capability gate `cof run hub/entry` applies, instead of reaching the
  resolved path without it; neither ever prompts, so an unconsented entry
  refuses with the same message a script or CI run gets.
  `circuitry.api.run_orchestration`/`run_shared_orchestration` take a new
  `allow_capabilities=[...]` parameter — the embedding program's own,
  never-persisted consent for one call, since it is the host deciding what
  runs. The MCP server's `run_orchestration` tool resolves a bare
  orchestration name against the same library registry `cof run` does and
  applies the identical gate; neither it nor the REST trigger exposes any
  field a caller can use to grant capabilities on their own behalf — only a
  document whose digest was already consented via `cof trust` runs. A
  `use: ref:` child reached from a REST- or scheduler-run, path-trusted
  top-level document (#284) stays independently gated either way, unaffected
  by any of the above. See `docs/threat-model.md` §9.
- **Capability consent (#275, #334) now closes two more holes: a fetched
  document named by its cache path, and a `run-library` replay.** A
  `github`-type library source's own cache directory is where its fetched
  subtree lives; naming a cached document by that raw, resolved (symlinks
  followed) path — rather than by the library name `cof run hub/entry`
  resolves — used to look like an ordinary run by path (#284), skipping the
  whole-document gate entirely. CLI, TUI and MCP callers alike now get the
  same gate either way: `circuitry.cli.runtime_shim.run()` classifies the
  resolved `orchestration_path` once, centrally, so a document inside any
  configured refreshable source's cache (`LibraryRegistry.is_cache_path`)
  is treated as fetched content regardless of which string named it — an
  MCP caller naming an absolute path is not the host, and must not be able
  to claim by-path trust just by pointing at the file instead of the name.
  A `cof fetch -o file.yml` copy saved outside the cache is unaffected,
  still trusted per #284, as documented. Separately, replaying a
  `cof run-library` run via `cof run --last` or the TUI Runs view's
  `Ctrl-R` had been skipping the gate since before #334: `run-library`'s
  own `--last` stash now carries its `remote_library_source` classification
  through to the replay, same as `cof run`'s stash already did. See
  `docs/threat-model.md` §9.
- **A fetched document named by its cache path is now a limited document
  for its `runtime:` block too, not just capability consent.** #340 made a
  document whose resolved path (symlinks followed) lies inside a library
  source's own cache directory count as fetched content for capability
  consent, but a run of such a path still used `trust_document=True`, so
  its `runtime:` block (adapter endpoints, plugin settings) applied as if
  the host had written it — a library document run by *name* was already
  limited, and the cache path was a second, unguarded door to the exact
  same file. `circuitry.cli.runtime_shim.run()` now overrides
  `trust_document` back to `False` whenever `LibraryRegistry.is_cache_path`
  says the resolved path is a cache path, next to the classification #340
  already made there — so every surface built on it (CLI, TUI, SDK, MCP,
  REST) inherits the fix: the document's `runtime.adapters`, `runtime.plugins`
  and similar host-level keys are dropped the same way an untrusted
  library-name run drops them, even when a caller (the SDK's own default)
  passes `trust_document=True` for a path it did not actually choose. The
  same override now also covers `cof run <path> --resume <run-id>`'s lookup
  of the document's `runtime.persistence` backend (previously resolved
  before `run()` ever saw the document) and `cof check`/
  `validate_orchestration`'s "Applied host settings" notice, so neither can
  be pointed at attacker-chosen persistence infrastructure or report a
  cache-path document as trusted when it will not actually run that way. A
  `cof fetch -o file.yml` copy saved outside any configured source's cache
  is unaffected, still trusted per #284, as documented. See
  `docs/threat-model.md` §6.
- **Backend detection no longer prints any part of an API key.** `cof setup`,
  `cof setup --json`, and `cof doctor` reported the first 8 characters of
  `OPENAI_API_KEY`/`ANTHROPIC_API_KEY` in their "API key set (...)" detail;
  that detail now names the variable only, e.g. `API key set (OPENAI_API_KEY)`.
- **`cof setup` no longer echoes API keys typed at its prompts.** The
  `OPENAI_API_KEY`/`ANTHROPIC_API_KEY` prompts in the setup wizard now pass
  `hide_input=True`, so the key is not shown on the terminal while typing.
- **electricity: one shared nesting-depth limit, so deeply nested input can no longer abort the process.** `electricity-value::MAX_DEPTH` (512) is now the single constant every crate that reads, writes or evaluates nested data shares, rather than each picking its own: `electricity-json`/`electricity-yaml` re-export it (unchanged behavior). `Value`'s `Drop` is now iterative regardless of depth — previously, a `Value` built at run time deeper than `MAX_DEPTH` (not reachable through this workspace's own JSON/YAML readers, which already enforced the limit, but reachable from a future state merge or loop that wraps a value) could abort the whole process when dropped, rather than merely failing; `Value::depth()` lets a caller check a run-time-built value before `py_str`/`py_repr`/equality/hashing/ordering, which still recurse. `electricity-cel` now pre-scans an expression's combined bracket-and-operator-chain nesting and rejects anything over its own, much smaller `MAX_NESTING_DEPTH` (64) before ever handing it to the `cel` crate's parser — measured directly, an unoptimized debug build of that parser overflowed a 2 MiB thread stack at as few as 12 levels of nested parentheses/brackets, and an arithmetic (`1+1+...`) or sequential-index (`x[0][0]...`) chain overflowed the same stack, in both debug and `--release`, at 1300–1700 terms, well inside the 4096-character expression cap — while chained unary `!` or a long `&&`/`||` chain never came close — and bounds its own `Value` → CEL conversion by the shared `MAX_DEPTH`. `electricity-template` rejects a template whose `{{#section}}`/`{{^section}}` tags nest more than its own `MAX_SECTION_DEPTH` (64) deep at tokenize time: deep section nesting isn't just a stack risk but a CPU-time one, since rendering clones the whole current scope stack on every section, making render time grow with the cube of nesting depth.
- **A prompt file or document can no longer change between a security check and the compilation that follows, without being asked about again or refused.** Capability consent — `cof trust`, the check before a run starts, and the check for a library child referenced with `use: ref:` — used to read the orchestration document and every prompt file it references with its own, separate read from the one compilation performed moments later. A file edited in that window was compiled and run with content nobody consented to. `cof run --resume`'s own change check (a separate safety check, not part of capability consent) had the same gap in its own fallback for a state saved by a release before #407. Every one of these checks now reads a document and its prompt files once, from the same bytes the compile step itself reads, so none of them can disagree with what was actually compiled and run.
- **A secret cut off by an excerpt now stays scrubbed.** A subprocess tool's `parse: json` error used to quote `stdout[:200]`, which could leave the first part of a host-`env` secret printed starting just before that cut unscrubbed, since a whole-value scrub of the excerpt alone can no longer find the complete value to replace once it's severed; the scrub now runs on the whole stdout first, on both engines. The same applied to `http`'s error excerpt when a server echoed the token with JSON escapes (a backslash before a literal `/`, or a `\uXXXX` escape of a non-ASCII character): the raw-text scrub now also matches each secret's JSON-escaped forms, and the parsed `error`/`message`/`detail` field the excerpt reads is scrubbed again after decoding, on both engines.
- **Doc fix:** the schema's `params` description for a `{secret: ...}` reference now says it needs a string `secret`, matching the code's own rule (`orchestration.schema.json`, both copies).
- **Two more `network`-tagged tools no longer write a local file for a limited document.** `comfyui`'s `image_output` defaults to `path`, which saves the generated image to `image_dir`, and `s3`'s `mode: get` writes the fetched object to `path` when one is given — both under the `network` capability alone, the same gap `http`'s `save_to` closed (#602). A limited document (a library entry, a `use: ref:`/generated-plan child) must now set `image_output: base64` or `image_output: url`, or omit `path` under `mode: get`, written literally where `cof check` can see them; anything else it can see there — the default, a template, or `image_dir` alone — fails `cof check`, and only a `params_json` override of an otherwise-safe literal, a profile that switches the provider after that check, or, for `s3`, a `mode` that isn't a literal at all (a template or `{from: ...}`), is caught later, at dispatch. A bundled or library entry that needs to write locally can be ejected (`cof eject <name>`) and run by path instead, which keeps today's behaviour, as does any document run by path directly. electricity doesn't implement either provider yet, so it continues to refuse both with the preview marker regardless.
- **A generated document can no longer widen the shell allowlist or use any
  tool, and the check now runs at dispatch time, not only when the document
  is first compiled.** A reflector's plan, and a `use` whose `inline:` is
  rendered from state (e.g. `inline: "{{{prime.plan.value}}}"`), carried a
  `shell` effect's own `params.allowed_commands` and a `service` effect's
  `params.shell: true` at face value, and could invoke any tool provider at
  all — a `scripted` reply containing a `shell` effect ran whatever command
  it named, with no warning. A document whose own text already breaks a
  rule is still refused up front, before any of its effects run; the
  authoritative check now also runs right before every tool effect inside a
  generated document actually dispatches, on every attempt, against its
  final provider and params — after Mustache rendering and the
  `params_json` merge — so a value only known at dispatch time (a
  `params_json` overlay, a `{from: ...}` reference that only resolves to a
  disallowed value once rendered) is caught too; a refusal there fails that
  one attempt and is never retried.

  A generated `shell` effect's `allowed_commands` may only narrow the
  effective allowlist — the union of the host config's default/pinned
  commands and every literal `shell` effect's own `allowed_commands`
  already in the document that generated it — never widen past it. A
  generated `service` effect's `shell` is decided the same way the
  `service` plugin itself decides it, and a true value is refused outright;
  a `service` effect that starts a process without `shell: true` has its
  executable checked against the same allowlist, as a bare name — a path
  never counts as a member of it. A generated `service` start's own
  `env` can no longer set `PATH` or any `LD_*`/`DYLD_*` key, which would
  otherwise let it redirect how that executable resolves or loads.
  `params_json` can never set `allowed_commands` or `shell` on any effect,
  generated or not. A `service` effect's `shell:` written as a
  `{from: ...}` reference is refused the same way inside a generated
  document, by `cof check` and at run time; write it as a literal `true` or
  `false` there. Outside a generated document, `shell:` may still be a
  `{from: ...}` reference, resolved and coerced by the `service` plugin's
  own rules, exactly as before this change. A
  generated document may use only the tool providers the document that
  generated it already uses itself, statically, plus whatever the
  generating `use`/`reflector` effect's own literal `allow_tools:` field
  adds — and that allowance is inherited: a document nested inside an
  already-generated one is generated too, including a `use:
  {path:}`/`ref:`/`orchestration:` child, which no longer gets a fresh
  ceiling of its own just because it names a separate file; its own
  `allow_tools:` can never grant anything beyond what the enclosing
  document was itself allowed. A decomposition plan runs with the enclosing
  context's own limits when it already has any; otherwise with the document
  it serves's own providers plus a fixed set of side-effect-free data tools
  it has no generating effect to carry an `allow_tools:` for (`json`,
  `regex`, `math`, `cel`, `clock`, `base64`, `hex`, `uuid`,
  `validate_yaml`) — `csv` and `hash` are deliberately not in that set, since
  both can read an arbitrary local file by path. An author-written
  `inline:` whose structure is literal, with only scalar values templated
  in, is unaffected, as long as its unrendered text parses as YAML (quote a
  tag that stands for a value: an unquoted `{{x}}` reads as a YAML flow
  mapping, and the child then counts as generated) — only a document whose
  structure only exists because it was rendered is held to this, and a rendered value at a
  security-sensitive field (including a nested `inline:`, `path:`, `ref:`
  or `orchestration:`) counts as generated even inside an otherwise-literal
  structure.

  If your own reflector's or `use` effect's plan already uses a tool its
  document doesn't otherwise use, add that provider to its `allow_tools:`
  list to keep it working. If a generated `shell` effect ran a command
  outside the default allowlist, either add the command to a literal
  `shell` effect's `allowed_commands` somewhere in the document that
  generates the plan, or pin it host-wide via
  `runtime.plugins.shell.allowed_commands`. If a decomposition plan's own
  merge step used `csv` or `hash` with `from_path`, or any other tool
  outside the fixed safe set, move that step to the document the plan
  serves instead (so the plan inherits it statically) or reshape the merge
  to use one of the safe tools.

  Both engines apply the identical rule and the same refusal text. See
  `docs/threat-model.md`'s "Generated documents" section and the
  orchestration reference's "Generated documents and tools".
- **The config directory and the `--last` stash are now created with the modes the threat model promises.** `cof` creates `~/.config/circuitry` `0700` and the files it writes there `0600` whatever the umask — previously only `cof setup` applied those modes; the directory's own creation (on the first `cof run`, or the first service the `service` tool plugin starts) and the `--last` stash (`last-run.json`, holding every `-e` value of the most recent run) did not, so a first run under a permissive umask left the directory `0755` and the stash `0644`. `electricity` now applies the same modes. The stash is also written atomically (a sibling temp file, `0600` from creation, renamed over the old one), on both engines, so a crash mid-write can no longer leave a stash a reader sees half-written, or a stale temp file from an earlier crash be reused.
- **comfyui's curl calls, every tool's `raw["url"]` and cyberdiner's check
  follow the shared URL rules.** comfyui's image download, reference-image
  upload and reachability check now go through the same curl `--config` path
  as every other curl call, so `base_url` never appears on curl's command line,
  and they check the URL (scheme, port, proxy) before any I/O or file read.
  The `raw["url"]` a tool returns (`http`, `web_search`, `weather`, `webhook`,
  `web_fetch`, `playwright`, `screenshot`, `rss`, `surrealdb`) no longer
  carries the URL's userinfo or credential query values, on both engines.
  cof's `cyberdiner` check reports a schemeless `expo_url` as a `host:` entry
  instead of raising urllib's "unknown url type".
- **One URL redaction rule per engine, applied wherever a URL is named.** A
  value under a URL key (`url`, `base_url`, `api_base`, `endpoint`,
  `expo_url`, `proxy`, or any key ending in `_url` or `_proxy`) in
  `runtime.effective_settings`, `--out`, `--json`, `--live-state` and
  `last-run.json` now loses userinfo hidden after the path, a schemeless
  `user:pass@host` or `token@host` prefix, and credential query values. Only
  those parts change: the rest of the URL is not decoded, re-encoded or
  normalised. A proxy value is always cut at its last `@`. Every other string
  is redacted exactly as before, so e-mail addresses, model ids such as
  `name@20240620`, compact JSON and `mailto:` links pass through unchanged.
  `cof run --last` refuses to replay a stashed value with the marker anywhere
  in it.
- **Fewer places print a URL raw.** cof's verbose progress labels, `cof
  doctor`/`cof setup`'s detection table (`cof setup` still writes the real
  configured value), library-source fetch errors, the `rss` tool's fetch error
  and comfyui's scheme refusal now redact the URL they name. Exception text
  from `webhook`, `web_fetch`, `mcp`, `surrealdb`, `playwright` and
  `screenshot`, and a curl-backed adapter's response-body excerpt, have any
  embedded URL scrubbed.
- **`cof doctor`, library sources and the `rss` tool check a URL before
  fetching it.** A URL whose password contains a `/`, or that has no port,
  used to reach urllib and come back as an `InvalidURL` error showing part of
  the password. They now run the shared `check_url` first, as the `http` tool
  does.

## [0.1.0] — 2026-05-08

First public release.

### Added

- **Cybernetic orchestration runtime.** Effects (`prompt`, `dynamic`, `loop`, `if`, `reflector`, `use`, `tool`) compose via deterministic state paths. State observed by interpolation enables genuine feedback chains.
- **`cof` CLI** with `run`, `check`, `validate`, `inspect`, `list`, `info`, `eject`, `gen`, `setup`, `doctor`, `init`, `version`, `fetch`, `run-library` subcommands.
- **Bundled orchestrations** — `hello`, `article-summarizer`, `comic-strip`, `meta-orchestrator`, `orchestration-improver`, `orchestration-improver-judge`, plus per-primitive templates.
- **Adapters** — `OllamaAdapter`, `OpenAIAdapter`, `AnthropicAdapter`, `LiteLLMAdapter`, behind a `Adapter` Protocol with `build_adapter` factory.
- **Tool plugins** — `ffmpeg` (drawtext, filter_complex, panel composition), `comfyui` (txt2img + img2img with reference image upload), behind a `ToolPlugin` Protocol with `build_plugin` factory.
- **JSON Schema validation** of all orchestration YAML at compile time, with explicit opt-out for `use(inline:)` (default is enforced validation).
- **Layered configuration** — CLI flags > env vars > project `circuitry.config.json` > global `~/.config/circuitry/config.json` > defaults.
- **`--last` replay** — `cof run --last` re-runs the most recent orchestration with the same arguments, sourced from `~/.config/circuitry/last-run.json`.
- **Live state streaming** — `--live-state` writes state atomically after each effect for external monitoring.
- **Programmatic API** — `run_orchestration`, `run_shared_orchestration`, `validate_orchestration`, `inspect_orchestration`, `inspect_divergence_paths`, `CircuitryExecutionError` exported from `circuitry.__init__`.
- **Stability commitments** — `docs/stability.md` enumerates the public API surface (Python re-exports, `cof` CLI flags, JSON Schema, state path conventions) and the deprecation policy.
- **Threat model** — `docs/threat-model.md` documents inline-orchestration validation, plugin sandboxing, credential handling, telemetry stance ("none"), and explicit non-goals.
- **Secret redaction** — credential-bearing fields in `runtime.effective_settings` and `~/.config/circuitry/last-run.json` are redacted via a centralized helper before serialization.
- **Community files** — `LICENSE` (MIT), `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CONTRIBUTING.md`, GitHub issue and PR templates.
- **CI** — pytest with coverage, ruff, and mypy across Python 3.9–3.13 on every push and pull request, plus an offline smoke job that validates every bundled orchestration.

### Notes

- The PyPI distribution is published as `circuitry-cof` because the `circuitry` name was already taken. The Python import name remains `circuitry` (`from circuitry import run_orchestration`). Install with `pipx install circuitry-cof` once the first release is published, or via the install script for the time being.
- Circuitry collects no telemetry. See [SECURITY.md](SECURITY.md).

[Unreleased]: https://github.com/KenanKStipek/circuitry/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.5.0
[0.4.1]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.4.1
[0.4.0]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.4.0
[0.3.0]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.3.0
[0.2.2]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.2.2
[0.2.1]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.2.1
[0.2.0]: https://github.com/KenanKStipek/circuitry/releases/tag/v0.2.0
[0.1.0]: https://github.com/KenanKStipek/circuitry/tree/f68fc85ef0bc645718d74eebab9d50d92109f120
