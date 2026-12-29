# `ask` tool plugin: a question to a person

An `ask` step puts a question into a run, and its value is the answer. A later
step can go one way or another by it, as with any other value.

**What it can do now.** You give the answers when you start the run, over stdin
or in a file (`--answers`), or let the questions take their defaults
(`--no-ask`). A run can't show you a question and wait for you yet: a question
without an answer fails its step.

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

**Of the whole form:**

| Param | Meaning |
|---|---|
| `question` or `fields` | One question, or 1 to 100 fields by their names. Exactly one of the two |
| `title` | One line above it. Without one: the question, or the step's name |
| `details` | A text to read before answering, over several lines |
| `countdown` | How long it waits for a person before the defaults count: `90s`, `20m`, `2h`, `1h30m`, `1d`, or `true` for an hour. It is checked, and does nothing yet, because no question waits |

**Of a field,** in `fields.<name>`, or beside `question`:

| Param | Meaning |
|---|---|
| `question` | What is asked. Without it, the field's name |
| `type` | `string`, `integer`, `number`, `boolean` or `array`. Without it, the type of the options, else `string` |
| `options` | 1 to 1000 to choose from, all of one type: each a value, or `{value, label, description, preview}` |
| `other` | `true`: an answer of one's own is allowed beside the options |
| `order` | `true`, for an `array` with `options`: the order of the answer counts. Else the value has the order of the options |
| `lines` | How many lines the field for a text has, 1 to 50 |
| `min`, `max` | The least and the most of a number, or how many of an `array` |
| `format` | For a text: `date` (`2026-12-30`), `time` (`14:30`), `date-time` (`2026-12-30T14:30`), `file` or `folder` (it has to be there; from the folder that the run works in, or `~/`) |
| `default` | The answer if nobody gives one. It has to be a valid one |
| `required` | `false`: it can stay empty, and is `null` then, or `[]` for an `array` |
| `when` | Only in `fields`: a [CEL](../orchestration-reference.md#cel-expressions) expression over the fields before it, by their names. If it is false, the field isn't asked and is `null` |
| `page` | Only in `fields`: the name of the page that the field is on |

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
4. Otherwise nobody can answer, and the step fails. Its `on_error` counts.

With both options, the file goes first. `cof run`, `cof run-library` and
`electricity run` have them, and read stdin. Whoever runs a document in another way (the SDK,
MCP, a web service, `cof tui`, `electricity <config> <document>`) gets the
defaults, unless the program that starts the run says otherwise
(`RunRequest(answers=..., no_ask=False)`).

`osi` and Circuitry Studio start a run with neither option for now, so a question
fails there, even if it has a default.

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
  gets the next line. After the last line, nobody can answer.
- **UTF-8**, whatever the terminal is set to, and at most 1 MiB for a line.
- **Only what is needed is read,** when it is needed. A question waits until its
  line is there, and other branches go on meanwhile. What a run doesn't need stays
  in the pipe.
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

## On record

`meta.question` of the step says when it was answered, and from where:

```json
{"answered_at": "2026-12-30T09:12:44.120000+00:00", "from": "answers", "waited_ms": 0}
```

`from` is `answers`, `stdin` or `default`. `waited_ms` is how long a person was
waited for, so it is always 0 for now. `--events` has a line `answer` right before the
`end` of the step, without the answer itself:

```json
{"v":1,"seq":12,"ts":"…","ev":"answer","id":7,"path":"prime.approve","from":"answers","waited_ms":0}
```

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
