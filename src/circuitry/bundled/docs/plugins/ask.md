# `ask` tool plugin: a question to a person

An `ask` step puts a question into a run, and its value is the answer. A later
step can go one way or another by it, as with any other value.

The run shows the question and waits for you. You answer in the terminal in which
it runs, from another one with `cof answer`, in `osi` or in Circuitry Studio. If you
know the answers before, give them when you start the run.

```yaml
- type: tool
  name: publish
  provider: ask
  params:
    question: Publish these notes?
    options: [publish, stop]
    default: stop
- type: if
  name: gate
  if: {mode: cel, expr: "state.prime.publish.value == 'publish'"}
  then:
    - {type: yield, name: said, template: Off it goes.}
```

```bash
cof run release.yml                           # asks you, and waits
echo publish | cof run release.yml            # "publish"
cof run release.yml --no-ask                  # "stop", the default
cof run release.yml --answers answers.yml     # what the file says
```

```yaml
# answers.yml: the path of a step, and its answer
prime.publish: publish
```

## One question, or a form

With `question`, the step asks one thing, and its value is the answer. With
`fields`, it asks several, and its value has one entry for each, in their order:

```yaml
- type: tool
  name: approve
  provider: ask
  params:
    title: "Release notes for {{input.version}}"
    details: "{{{prime.draft.value}}}"
    fields:
      what:
        question: What should happen with these notes?
        options:
          - {value: publish, label: Publish, description: Tags the version and uploads the files.}
          - {value: change, label: Change Something, description: The model writes them again.}
          - {value: stop, label: Stop Here, description: Nothing is published.}
        default: stop
      change:
        question: "What should the model change?"
        lines: 4
        when: "what == 'change'"
```

Here `prime.approve.value` is `{"what": "stop", "change": null}` with the defaults.

<!-- params: ask -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `question` | text | see below | What to ask. The answer is the value of the step. |
| `fields` | mapping | see below | A form with 1 to 100 fields. The value of the step has the answer to each one under its name. |
| `title` | text | the `question`, or the name of the step | One line above the form. |
| `details` | text | nothing | A text to read before answering, over several lines. |
| `countdown` | text or true or false | `false` | How long to wait for a person before the defaults count: `90s`, `20m`, `2h`, `1h30m`, `1d`, or `true` for an hour. Without it, the run waits as long as it takes. |
| `type` | text | the type of the `options`, else `string` | What kind of value the answer is. `array` is a list, for more than one answer. One of `string`, `integer`, `number`, `boolean` or `array`. Only with `question`. |
| `options` | list | nothing | What to choose from, 1 to 1000: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false. Only with `question`. |
| `other` | true or false | `false` | Allows an answer of one's own, too. It can't be a text, so a template can't give it. Only with `options`. |
| `order` | true or false | `false` | Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`. It can't be a text, so a template can't give it. Only with `type: array`. |
| `lines` | whole number | nothing | How many lines there are to write a text in, 1 to 50. Not with `options`. Only with `question`. |
| `min` | number | nothing | The least that a number can be, or the fewest entries of an `array`. Only with `question`. |
| `max` | number | nothing | The most that a number can be, or the most entries of an `array`. Only with `question`. |
| `format` | text | nothing | What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`. One of `date`, `time`, `date-time`, `file` or `folder`. Only with `question`. |
| `default` | anything | nothing | The answer when nobody gives one. It has to be one that the field takes. Only with `question`. |
| `required` | true or false | `true` | Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`. It can't be a text, so a template can't give it. Only with `question`. |

Exactly one of `question` or `fields` has to be there.

You choose the names in `fields`. Under each name there can be:

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `question` | text | the field's name | What to ask. |
| `type` | text | the type of the `options`, else `string` | What kind of value the answer is. `array` is a list, for more than one answer. One of `string`, `integer`, `number`, `boolean` or `array`. |
| `options` | list | nothing | What to choose from, 1 to 1000: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false. |
| `other` | true or false | `false` | Allows an answer of one's own, too. It can't be a text, so a template can't give it. Only with `options`. |
| `order` | true or false | `false` | Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`. It can't be a text, so a template can't give it. Only with `type: array`. |
| `lines` | whole number | nothing | How many lines there are to write a text in, 1 to 50. Not with `options`. |
| `min` | number | nothing | The least that a number can be, or the fewest entries of an `array`. |
| `max` | number | nothing | The most that a number can be, or the most entries of an `array`. |
| `format` | text | nothing | What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`. One of `date`, `time`, `date-time`, `file` or `folder`. |
| `default` | anything | nothing | The answer when nobody gives one. It has to be one that the field takes. |
| `required` | true or false | `true` | Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`. It can't be a text, so a template can't give it. |
| `when` | text | it is always asked | An expression in CEL that reads the fields before this one by their names, such as `what == 'change'`. When it is false, the field isn't asked, and its answer is `null`. |
| `page` | text | nothing | The name of the page that the field is on, for a form with several pages. |

An entry of `options` can be a mapping, with:

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `value` | anything | **an error** | What the answer is when this one is chosen: a text, a number, or true or false. |
| `label` | text | the `value` | What the person sees. |
| `description` | text | nothing | A sentence that says more about it. |
| `preview` | text | nothing | A longer text to look at before choosing, over several lines. |

<!-- /params -->

- **`required: false`** lets a question have no answer. A template can leave a part out
  then (`{{#prime.go.value}}...{{/prime.go.value}}`), and a condition in CEL can ask for
  it: `state.prime.go.value == null`. (`has(...)` is true, because the value is there.) If
  a later step has to go another way, it is clearer to let a field with `options` say so,
  and to ask for the text with `when`, as `what` and `change` above do.
- **`when`** is a [CEL](../orchestration-reference.md#cel-expressions) expression.
  It sees the fields before its own, by their names, and nothing else of the run.
- **Quote `yes`, `no`, `on` and `off`.** YAML reads them as true and false, so
  `options: [yes, no, later]` is an error that says so. A date or a time as a
  text needs quotes, too.
- **Templates and `{from: <path>}`** work as in every tool's params. `options:
  {from: prime.found.value}` offers a list that a step has found.
- **Not for passwords.** Answers are saved with the run. Put a secret in
  [`runtime.secrets`](../orchestration-reference.md#secrets-in-http-headers-and-a-subprocess-tools-env).
- **`timeout_ms`, `retries`, `group`, `prompt` and `model`** can't be on the
  step. A question holds no place of `runtime.max_concurrency` either.
- **A mistake in the form** is an error of `cof check`, at its line. What has a
  tag in it is checked when the step runs, and fails the step.

## Where the answer comes from

1. **`--answers FILE`**, in YAML or JSON.
2. **`--no-ask`**: the defaults.
3. **stdin**, if it isn't a terminal: each line answers the next question.
4. **You**: the run [waits for your answer](#when-the-run-waits-for-you).

With both options, the file goes first. `cof run`, `cof run-library` and
`electricity run` have them, and read stdin. Whoever runs a document in another way (the SDK,
MCP, a web service, `cof tui`, `electricity <config> <document>`) gets the
defaults, unless the program that starts the run says otherwise
(`RunRequest(answers=..., no_ask=False)`).

**The file** has the path of each step, as in `--events`, and its answer:

```yaml
prime.publish: publish
# A form: an entry for each field. One that is missing takes its default.
prime.approve: {what: change, change: "Shorter, please"}
# In a loop: one answer for each time that it is asked, in order.
prime.notes.approve:
  - {what: change, change: Shorter}
  - {what: publish}
# Or for one pass alone.
prime.each.iter_2.go: stop
```

- **Passes.** Without pass numbers, a path stands for all passes of a loop. If
  several fit, the one with the most numbers counts.
- **A list** is one answer for each time. When it has run out, the step fails.
  So an answer that is a list itself is a list in a list: `prime.tags: [[New, Fixed]]`.
- **Branches that run at the same time** take from a list in any order. Name
  the passes there.
- **An option** can be named by its value or by its label. A number, true or
  false, and a list can be a text, as with `-e`.
- **An empty text or `null`** means that nothing was chosen. It doesn't take the default.
- **A path where no step asks** is an error before the run.
- **An answer that doesn't fit** fails the step, with every mistake in it.

**Over stdin,** one line is one answer, in the order in which the questions are
asked:

```bash
echo publish | cof run release.yml
cof run notes.yml <<'END'
{"what": "change", "change": "Shorter, please"}
{"what": "publish"}
END
```

- **For `question`**, the line is the answer, as it is: `publish`, `12`, or
  `New, Fixed` for a list. **For `fields`**, it is a JSON object, as in the file.
- **A line that doesn't fit** fails the step. It is used up: the next question
  gets the next line. After the last line, the run waits for you.
- **UTF-8**, whatever the terminal is set to, and at most 1 MiB for a line.
- **Only what is needed is read,** when it is needed. A question waits until its
  line is there, and other branches go on meanwhile. What a run doesn't need stays
  in the pipe.
- **If no line comes** for a second, a line on stderr says which question waits. As
  long as stdin is open, that question can't be answered with `cof answer`. If you want
  that, start the run with `< /dev/null`.
- **Branches that run at the same time** take their lines in the order in which
  they happen to ask. Use `--answers` there, and name the passes.
- **The other steps get an empty stdin** in a run of a document that asks, or that
  lets a plan ask, or that uses one of these, whichever way the answers come. So a
  `shell` step before the question can't take its line away. In every other
  document, a program that a step starts reads the stdin of the run. A document
  that a step of the run has only just written counts from when it starts. If it
  only asks through a document that it uses, it counts from when that one starts,
  and a step before it can still take a line.

**`--no-ask` looks first.** If a question has neither a default nor an answer,
the run doesn't start, and says which. It looks into the documents that the
document uses, too, and at a `reflector`'s own steps. Where an `on_error` takes
the failure, it is a warning. Some things can't be seen beforehand, and there the
step fails:

- the steps that a model writes during the run,
- how often a loop asks: an answer for one pass, or a list that is too short, looks
  like enough,
- with `--resume`, a question that is asked again although it was answered, because a
  step before it runs again.

**With other options.** `--dry-run` asks nothing, and the value is `null`.
`--resume` and `--from` don't ask again what they reuse, but a `finally:` always
runs again. If `--from` starts inside a loop, a `reflector` or a document that is
used, `--no-ask` also counts the questions in there that are answered already:
give their answers with `--answers`. `--last` takes the same answers as the last
run, from the same file; lines of stdin have to be given again. In a `finally:` after Ctrl-C, a question takes its
default.

## When the run waits for you

In a terminal, the question is a form below the lines of the run:

```
───────────────────────────────────────────────────────────────────────────────
                                                          release.yml › approve

 Release notes for 1.2

 │ - Durations can have two units.

 What should happen with these notes?

   1. Publish
      Tags the version and uploads the files.
   2. Change Something
      The model writes them again.
 ❯ 3. Stop Here
      Nothing is published.

───────────────────────────────────────────────────────────────────────────────
 ? Waits for You · 0s   goes on with Stop Here in 2:00:00
 enter Choose  ↑↓ Move  esc Later  ctrl+c Stop the Run
```

The last line always says which keys work where you are:

| Key | What it does |
| --- | --- |
| `enter` | Chooses, and goes on to the next question. If there are several pages, it goes from a text, a number or yes and no to the next page. At the end it sends the answer. |
| `↑` `↓` | Go through a list, and through the lines of a text. |
| `1` to `9` | Choose an option of a list at once, and go on to the next question. At the last one, `enter` sends the answer. |
| `space` | Ticks an entry, where several can be chosen. In a long list, you can type a part of the next name right after it. |
| `alt+↑` `alt+↓` | Move an entry of a list with an order. |
| `←` `→` | Change a number, yes and no, or the choice in a row of options. |
| `tab` `shift+tab` | Go to the next field and back. In a path, `tab` completes it. |
| typing | Fills in a text, and searches in a list of nine or more: the first one that fits is chosen. If none fits and the list takes other answers (`other`), what you have typed is one, and `↑` goes back to the list. |
| `v` | Shows all of a long text, and goes back to the form. While you type a text, it is `pgdn`. |
| `ctrl+j` | A new line, in a text with `lines`. |
| `ctrl+g` | Opens a text with `lines` in your editor: `$VISUAL`, else `$EDITOR`, else `vi`. |
| `esc` | Later: the form goes away, and the run goes on waiting. `enter` shows it again, with what you had filled in. |
| `ctrl+c` | Stops the run. In your editor, it is for the editor. In [`cof answer`](#from-elsewhere), it only leaves that, as `esc` does there, and the last line says `ctrl+c Quit`. |

- **A form shows all fields of a page.** If the fields are on several pages
  (`page`), you see all your answers at the end, before they are sent.
- **The `details` have all the lines that are free** in the terminal, but for four that
  stay for the run. `v` shows the rest.
- **A text can have any length,** and you can paste one with many lines. The box for it
  begins with four lines and grows with it, up to `lines` or a third of the terminal.
- **Several questions at the same time** come one after the other, the oldest first.
- **It isn't time that the run works.** A [limit on its time](../orchestration-reference.md#limits-for-a-whole-run)
  stands still while nothing else works.
- **Other branches go on.** What they print stands above the form. A question takes no
  place of `runtime.max_concurrency`. While your editor is open, there is no form to
  stand above, so what they print lands on the editor's screen. In Vim, `:redraw!`
  clears it away.
- It is written to stderr, also with `--quiet` and `--json`, so `cof run ... > out.json`
  can ask, too. What is typed before a question is there doesn't count.
- **Colors** are the 16 of your terminal. If it says that it has all of them
  (`COLORTERM=truecolor`) and which background it has, the form has colors of its own
  for a dark or a light one. With `NO_COLOR`, there are none.
- **The terminal is as it was** when the form goes, whatever ends the run, also after
  Ctrl-Z. Only for `kill -KILL` and `kill -STOP` no program can do anything: if your
  terminal doesn't show what you type after one of these, `stty sane` or `reset` helps.

### In plain text

A screen reader can't follow a form that is drawn. With `CIRCUITRY_FORMS=plain`, the
question comes in plain text, line by line. So it does with `TERM=dumb`, in a terminal
with fewer than 60 columns or 16 lines, and under Windows:

```
release.yml asks at prime.approve:
Release notes for 1.2

- Durations can have two units.

Without an answer, the defaults count in 2h. Each line that you type stops the clock for 5 minutes.
Ctrl-D puts it off, and Ctrl-C stops the run.
Answer it from another terminal with: cof answer 1f0c2a9b

What should happen with these notes?
  1. Publish: Tags the version and uploads the files.
  2. Change Something: The model writes them again.
  3. Stop Here: Nothing is published.
Number or name (Enter: "Stop Here"):
```

- **A form is asked field by field.** At its end you see all your answers. Enter
  sends them, and a number lets you change one.
- **An option** is chosen by its number or its name. If the options are numbers
  themselves, they have none. Where an answer of your own is allowed and it is a
  number, put it in quotes: `"7"`.
- **`-`** is no answer, where there is a default and none is needed.
- **`\`** at the end of a line goes on in the next one, for a text with `lines`. A
  terminal takes some 1,000 to 4,000 characters in one line. `cof answer` with an answer
  behind it, and `--answers`, take more.
- **Ctrl-D** (Ctrl-Z and Enter under Windows) puts a question off, and the run goes
  on waiting. Enter shows it again.
- What others print stands above the question, which is then shown again.

### From elsewhere

**From another terminal,** `cof answer` shows what waits, in runs of `cof` and of
electricity:

```bash
cof answer                                    # lists what waits, and asks one of them
cof answer release publish                    # the answer of a run
cof answer 1f0c --set what=change --set change=Shorter
cof answer release '{"what": "stop"}' --step prime.approve --json
```

```
$ cof answer release publish
release.yml (1f0c2a9b): prime.publish has its answer: publish
```

- **The run is named** by its label, its `name`, its document or its id. At least four
  characters of the id are enough, if nothing else is called that. The number that a
  question has in the list doesn't name a run, because the list can have changed.
- **If several questions fit,** nothing is answered, and the error lists them. `--step` names
  one by the path of its step. Two branches can ask at the same path. Each question there has
  a number, which it keeps as long as it is open: `--step 'prime.both.ok#2'`. A run that goes
  on after a restart asks them again, with other numbers.
- **The command says** which run has taken the answer, and ends with exit code 1 if none has.
  The first answer counts, wherever it is from.
- **In the form, `esc` and Ctrl-C** leave the question open. The run goes on waiting, and a
  countdown goes on. The last line says what counts then, and when:
  `release.yml (1f0c2a9b) still waits: "stop" counts in 7s.`
- **A file** in an answer is looked up from the folder of the run.
- **A step of a run** can't answer: there, `cof answer` is an error.
- **An answer that begins with `-`** goes behind `--`, because it would be an option:
  `cof answer notes.yml -- -5`.

**Without a terminal,** for instance in `cron` or in a pipe, a line on stderr says
that a question waits. The run then waits as long as it takes, so give a run that
nobody watches `--no-ask`, `--answers` or a `countdown`.

**In [Circuitry Studio](../studio.md#when-a-run-asks-you),** every question that waits on
your computer is on top of the **Runs** screen, whoever started the run, and you answer it
in a form.

**In [`osi`](https://github.com/KenanKStipek/circuitry/blob/main/oscilloscope/README.md#when-a-run-waits-for-you),** the runs that wait are
on top of the list, whoever started them, each with its question and its options. A run
that is open in `osi` shows the question on each of its screens, and the terminal's bell
rings once. `a` opens the same form as in the run's own terminal. A run that
[isn't there any more](#after-a-restart) goes on in `osi` after your answer.

**`countdown`** limits the wait. When the time is over, the defaults are the answer,
and what you had typed until then isn't used. If they aren't a whole answer, the step
fails, and its `on_error` counts. The clock stands still for five minutes after each
key that you press, here, in `cof answer`, in `osi` or in the Studio, and goes on when you put the
question off. In plain text, that is after each line. It also stands still while the computer sleeps.

**If you close the terminal** while a question is open, the run goes on without it,
and you can answer from another one. If no question is open, the run stops, as it does
otherwise. Under Windows, a console that closes always ends its programs. Ctrl-C stops a
run at any time, and its questions are gone with it. If the computer shuts down, [the
question stays](#after-a-restart).

A run that `osi` started goes on as well, and `osi` ends with it. But with `osi --log`
or `osi --glance`, a second hangup, which some shells send, ends the run after ten
seconds.

### After a restart

A question can wait for hours, and the computer can restart meanwhile. The question stays,
and the answer lets the run go on right after it. What was done isn't done again.

```
$ cof answer
1. release.yml asks at prime.approve: Release notes for 1.2
   Run 1f0c2a9b, paused, not running, asked at 2026-12-30 09:12
$ cof answer 1f0c publish
release.yml (1f0c2a9b): prime.approve has its answer: publish
release.yml goes on in this terminal.
```

What ends a run for good, and what only puts it aside, while a question is open:

| What happens | What becomes of the run |
| --- | --- |
| Ctrl-C, and Stop in `osi` or in the Studio | It ends: its `finally:` runs, and the question is gone. |
| SIGTERM, which a computer sends that shuts down or restarts | It is put aside. The steps that run are stopped, and its `finally:` doesn't run, because the run isn't over. A line says how to answer. The exit code is 143. |
| `kill -KILL`, a crash, a power cut; under Windows a console that closes, logging off, shutting down | It is put aside all the same. |
| The terminal closes | It goes on without its terminal. |

Without an open question, SIGTERM ends a run as always, with its `finally:`.

- **`cof answer`** starts the run again in its own terminal, once you have answered, and
  ends with the exit code of the run. It uses the engine that the run had, or `cof` if
  electricity isn't installed. A run that has all its answers goes on with `cof answer
  <run>`. `--no-start` only leaves the answer there, and so does `--json`, which gives
  the command that goes on as `goes_on_with`. If the run can't go on, `cof answer` is an
  error, and leaves no answer. With `--no-start` it leaves one and says why, with `--json`
  as `cannot_go_on`.
- **If somebody else lets the run go on** while you fill in its form in `cof answer`, the form
  goes along, with what you have typed. Your answer goes to the run that goes on. If what is
  around the question begins again there, the form ends, and says how to answer the new one.
- **`osi`** lists such a run as `paused, not running`. `a` opens the form, and the answer starts
  the run again, which is then `osi`'s own. `x` forgets it. One that can't go on is listed as
  `can't go on`, and the status line says why.
- **Circuitry Studio** lists such a run under Waiting for You, and as `Paused` among the runs. Your
  answer starts it again, as a run of the Studio.
- **`cof run --resume <run>`** does the same without `cof answer`, with the id of the run or
  the beginning of it, and so does `electricity run --resume <run>`. It needs no document
  and no inputs: the run has both. Options that say how it is shown and saved count, as
  beside `--last`. Only one run can go on with it: a second one is told so.
- **If it can't go on,** the list of `cof answer` says why, before you answer: the document or
  the folder of the run has gone, the document has changed, or an environment variable isn't set
  that a secret of the run or the key of its model comes from. Only one that was set when the run
  began is missed. With `--force`, `--resume` goes on with a document that has changed.
- **If it was in a document that it uses, and that one has changed,** the run goes on all the same,
  but that document begins again, with its questions, and your answer to one of them isn't used.
  The list says so before you answer, and with `--json` it has that as `begins_again`.
- **What you had allowed it** with `--allow-capabilities` still counts, for each library document
  that is the same as it was. One that has changed needs your yes again. Only the run itself says
  so, before its first step: your answer stays, and the message has the command that goes on.
- **`cof answer <run> --forget`** removes the run instead, with its questions. It asks first,
  unless you say `--yes`. What the `finally:` of the run would do isn't done then.
- **It goes on where it was.** A step that had ended isn't done again, whether it had worked or
  not. A failure that an `on_error` had passed over stays passed over. Any other one still counts,
  for the group around it, for the `finally:`, and for the exit code of the run. That is the
  difference to [`--resume`](../orchestration-reference.md#resuming-a-run-cof-run---resume) of a
  run that has ended: there you ask for another try, so the first step that had failed is done
  again, and so is what comes after it. If you want that here, let the run end first, and then
  use `--resume last`.
- **A step that was cut off begins again,** also if the shutdown had ended its program a moment
  before the run. (That can't be told of the program of a model, such as `claude` or `pi`: such a
  step can count as failed.) A group, a loop, a `use` or an `if` that a signal or a limit had
  stopped goes on, whatever its `on_error` says. (Such a `use` begins its document again, unless
  the state [keeps its steps](../orchestration-reference.md#complete-record-opt-in), and a
  `reflector` that was in a plan asks for another one.) Otherwise the rules are those of `--resume`: the run goes on in the pass of a loop and in the branch in
  which it was. A loop with `flow: tree` can be in several passes at once: it keeps those that
  have finished, if it has a name. In the document of a `use`, in a `finally:`, and in the plan of
  a `reflector`, it goes on after the last step that had ended, too, and the plan isn't made
  again. A question among a reflector's own steps lets the reflector begin again, with the plans
  that it had already run. If the run dies once more, it can go on once more, also if no
  question is open then. What only an earlier run had done, whose state the run began with
  (`--state`, or `--resume` after a failure), doesn't count as done if it had to be done
  again.
- **An answer counts for the question that you have seen,** and for no other. It counts if the
  run goes on in the very step that asked, also if the run dies in the moment in which it takes
  the answer. If what is around that step begins again, the next question can be about another
  draft or another item, although it reads the same. Then your answer isn't used, a warning says
  so, and you are asked again. This begins again:
  - a loop without a name, also if there is a group, an `if` or another loop between it and the
    question. Give the loop a name, and the run goes on in the pass in which it was. `cof check`
    warns of such a loop. (After a loop with a name, its last pass is
    `prime.<loop>.last.<step>`.)
  - a group or a `use` with [`resume: restart`](../orchestration-reference.md#resume-restart);
  - a reflector's own steps;
  - an `if` or a loop without a name in a `finally:`, and all that comes after it there;
  - the branches of a `flow: tree` group that have a step of the same name, because the state
    can't say whose it is;
  - the document of a `use`, if it has changed or gets other inputs now.
- **Once the run goes on,** a question from before the restart isn't in any list until its step
  asks it again, and nobody can answer it meanwhile.
- **If the form isn't the same any more,** because you have changed the document and go on with
  `--force`, you are asked again, and your answer is filled in where it still fits.
- **A countdown stands still** while the run isn't there.
- **The run works in the folder in which it began,** with the environment of the terminal in
  which it goes on. If a key is missing there, for a model or for a secret, it says so before its
  first step, and nothing is lost.
- **Answers that were given in advance** go on where they were. An answer of `--answers` that a
  step couldn't take is used up, and the next question gets the next one of the list. The run
  doesn't keep the lines of stdin: give `--resume` only those that are still to come, without
  the ones that a step had taken that has ended, well or not.
- **What a restart takes away is gone:** the files in `/tmp`, and a `service` that the run had
  started. Its step counts as done all the same. Start such things in a `dynamic` with
  [`resume: restart`](../orchestration-reference.md#resume-restart).
- **A run that a step of another run has started** isn't put aside: it ends with the run
  around it.
- **If the state can't be saved,** on a full disk for example, the question is asked all the
  same, and a warning says that it won't outlive a restart.

### Who can answer

While a question waits, it is a file in a folder that only you can open:
`~/.local/state/circuitry/questions`, or `circuitry/questions` in `XDG_STATE_HOME`, or
the folder that `CIRCUITRY_QUESTIONS_DIR` names. `cof answer` puts the answer beside
it. As long as a question is open, the state of the run is there as well, so that the
run can [go on after a restart](#after-a-restart). It has the inputs as you gave them, a
key or a password too. Of the environment variables that the run needs, only their names are
there, and no values. All of it stays until the run has gone on, or until `cof answer <run>
--forget`. Nothing of it goes over a network, and the folder is empty again when the run
ends.

Other users of the computer can't read or answer your questions. If the folder is open
to them, the step fails and says which `chmod` helps. A program that runs as you can
answer, as it could type for you. So a question protects you from a mistake, and not
from a program that you have started and that wants to do harm.

## On record

`meta.question` of the step says when it was answered, and from where:

```json
{"id": "1f0c2a9b-…/1", "asked_at": "2026-12-30T09:12:02.120000+00:00",
 "answered_at": "2026-12-30T09:12:44.120000+00:00", "from": "terminal", "waited_ms": 42000}
```

- **`from`** is `terminal`, `cof answer`, `osi`, `studio`, `countdown`, `answers`, `stdin` or
  `default`.
- **If a step couldn't take its answer** from `--answers`, it has only `{"from": "answers"}` there.
- **`waited_ms`** is how long the run waited for a person. It is 0 if it didn't have to,
  and then there are no `id` and no `asked_at`.
- **While it waits,** `--live-state` has only `id` and `asked_at` there.

`--events` has a line `ask` when a question begins to wait, and a line `answer` right
before the `end` of every step that has its answer. The question and the answer
themselves aren't in it:

```json
{"v":1,"seq":11,"ts":"…","ev":"ask","id":7,"path":"prime.approve","countdown_ms":7200000}
{"v":1,"seq":12,"ts":"…","ev":"answer","id":7,"path":"prime.approve","from":"terminal","waited_ms":42000}
```

The time in which a question was open and nothing else worked is
`runtime.last_run.totals.paused_s`, in seconds.

The answer and the form are in the saved state, like the value and the params of every step.

## Who may ask

- **Your own document** may.
- **A document from a library** needs your yes to `ask`, like for `shell` or
  `network`: see [Trust](../guidebook/12-trust.md#when-you-are-asked).
- **Steps that a model writes during the run** may only if the `reflector` or
  the `use` says so, with a literal `allow_tools: [ask]`. That your document
  asks something itself isn't enough. The parts of a prompt that Circuitry
  splits up never may.
- Control characters, and those that turn the direction of a text, are taken out
  of what is shown. The value of an option stays as it is.
