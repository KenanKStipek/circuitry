# Tools

A model writes text. It can't open a file, run a test or look at a web page. At the end of this chapter your documents can, and the agent reads the code that the issue is about before it says what to do.

## Something to work on

From here on the agent needs a repository. This one is as small as they get. Make a folder `durations`, and put two files in it. The first is `durations.py`:

```python
"""Durations as people write them: 90s, 5m, 2h."""

import re

SECONDS = {"s": 1, "m": 60, "h": 3600}


def parse_duration(text):
    """Return the number of seconds in a duration."""
    match = re.fullmatch(r"(\d+)([smh])", text.strip())
    if match is None:
        raise ValueError("invalid duration")
    number, unit = match.groups()
    return int(number) * SECONDS[unit]
```

The second is `test_durations.py`. Two of its tests fail, for the reason that the issue gives:

```python
import pytest
from durations import parse_duration


def test_minutes():
    assert parse_duration("90m") == 5400


def test_hours_and_minutes():
    assert parse_duration("1h30m") == 5400


def test_minutes_and_seconds():
    assert parse_duration("2m5s") == 125


def test_nonsense():
    with pytest.raises(ValueError):
        parse_duration("soon")
```

Give it a history of two commits:

```bash
cd durations
git init
git add durations.py
git commit -m "Parse durations"
git add test_durations.py
git commit -m "Test durations with two units"
cd ..
```

Both files are also [in the book's examples](examples/durations/). If you'd rather use a repository of your own, take one with an open issue that quotes an error message.

## A step that does something

Where does the message "invalid duration" come from? A program knows, [ripgrep](https://github.com/BurntSushi/ripgrep), which searches files for a text. If you don't have its command `rg`, install it now.

```yaml
effects:
  - type: tool
    name: search
    provider: ripgrep
    params:
      args: [--line-number, --fixed-strings, invalid duration, "."]
      cwd: durations
```

```
Run succeeded

prime.search.value
./durations.py:12:        raise ValueError("invalid duration")
```

A `tool` step has a name and a value like every other step. `provider` says which tool, and `params` is what that tool wants to know. Every tool has its own `params`. For the ones that run a program, they are `args`, the words you would type after the program's name, and `cwd`, the folder to run it in.

No model took part in this, so it cost no tokens, and it gives the same answer every time.

Some seventy tools come with Circuitry. The [catalog](catalog.md) at the end of the book lists them all, and `cof list --extensions` prints their names. Some need a program, a key, or a Python package that isn't installed yet. `cof check` tells you what is missing before a run, and `cof doctor` tells you for all of them at once.

## Handing values to a tool

The error message shouldn't stand in the document. It is in the state, where `facts` left it. Put a reference in the place of the text:

```yaml
- type: tool
  name: search
  provider: ripgrep
  params:
    args:
      - --line-number
      - --fixed-strings
      - --
      - {from: prime.facts.value.error}
      - "."
    cwd: {from: input.repo}
```

`{from: <path>}` takes the value at that path and hands it over as it is. A list stays a list, and a number a number. And unlike a template, it doesn't put up with a gap. If there is nothing at the path, the step fails and says so:

```
prime.search: Tool effect 'search' param 'params.cwd':
'{from: input.repo}' did not resolve to a value.
```

If a gap is fine, say what to use instead: `{from: input.repo, default: "."}`.

Templates work in `params` too, for when a value is only a piece of a text. But here is a trap. In a prompt, `{{...}}` puts the text in as it is. In `params`, it rewrites four characters as web pages need them, `<`, `>`, `&` and `"`. The line `if a < b and name == "x":` arrives as

```
if a &lt; b and name == &quot;x&quot;:
```

Three braces leave everything alone:

```yaml
- type: tool
  name: look
  provider: fs
  params:
    path: "{{{input.repo}}}/{{{input.file}}}"
```

So in `params`: `{from: ...}` for a whole value, `{{{...}}}` for a piece of a text. If you keep to these two, you can forget about the rewriting. (There is one more way, `params_json`, for parameters whose names are only known when the step runs. It is in the reference.)

What about the lonely `--` in the example? The error message was written by a stranger, and copied by a model. If it began with `--`, `rg` would take it for an option. After `--`, most programs take nothing for an option any more. Think of this whenever a text that you didn't write goes to a program.

## When a program says no

Programs end with a number, the *exit code*. 0 means that all went well, and every other number fails the step. That is what you want, mostly. But some programs use the number to say something. `rg` ends with 1 when it found nothing, and `pytest` when a test failed. Neither is a breakdown. The answer is no.

`allow_nonzero: true` lets the step succeed whatever the number is. The value is what the program printed, and the number is in `meta.exit_code`, where a later step can ask for it. Next to it are `meta.stdout` and `meta.stderr`, the two places where programs print.

Many programs can print JSON. Then `parse: json` turns the output into a value with fields. This fetches an issue from GitHub:

```yaml
- type: tool
  name: issue
  provider: gh
  params:
    args:
      - issue
      - view
      - "{{{input.number}}}"
      - --json
      - title,body,labels
    cwd: {from: input.repo}
    parse: json
```

`{{prime.issue.value.title}}` is then the title, and nobody had to take a text apart.

One more way to fail is to say too much. A search in the wrong folder can print more than any model reads, and all of it would go into the state and the next prompt. So a step brings back 10 MB at most. A program that prints more is stopped, the step fails, and `meta.stdout` has the beginning, which is usually enough to see what went wrong. If you do want that much, say so with `max_output_mb: 50` in `params`. The same limit holds for a file that `fs` reads and for what `http` gets from the web.

## Files, programs, and the web

These are the tools you will use most.

**`fs`** works with files. `mode` is `read` (which you get without a `mode`), `write`, `append`, `list`, `stat`, `exists` or `delete`. This one saves the summary, and makes the folder if there is none:

```yaml
- type: tool
  name: save
  provider: fs
  params:
    mode: write
    path: notes/triage.md
    content: {from: prime.summary.value}
```

A path like this one starts from the folder in which you run `cof`, not from the document's. The same goes for `cwd`.

**`git`** and **`gh`** run the two programs of these names, with your own logins. You have seen `args`; that is all there is to them.

**`shell`** runs any program for which there is no tool, if you allow it by name:

```yaml
- type: tool
  name: build
  provider: shell
  params:
    command: make
    allowed_commands: [make]
    args: [docs]
    cwd: {from: input.repo}
```

Without `allowed_commands` it runs only `ls`, `cat`, `head`, `tail`, `wc`, `echo`, `pwd` and `date`. The name `shell` promises more than it does. It starts one program with its arguments, and nothing reads the line in between, so there are no pipes, no `*` and no `$HOME`. That is on purpose: text from a model can't smuggle in a second command. A text of several lines goes into `stdin`, not into `args`.

**`http`** sends a request. An answer in JSON becomes a value with fields, everything else stays text. The status is in `meta.status_code`, and 400 and above fail the step, unless you say `fail_on_error: false`:

```yaml
- type: tool
  name: issue
  provider: http
  params:
    url: "https://api.github.com/repos/{{{input.project}}}/issues/7"
    method: GET
```

For a request with a body, set `method: POST`, and put the body under `json`. If the service wants a key, don't write it into the document. Chapter 12 shows how to name a secret.

### Downloading a file with `http`

A picture or an archive isn't text. With `save_to`, `http` writes what it gets into a file:

```yaml
- type: tool
  name: screenshot
  provider: http
  params:
    url: {from: input.screenshot_url}
    save_to: downloads/screenshot.png
```

The value then says where the file is, how large, and what it is, and the state doesn't hold the content. The path has to stay inside the folder where you run `cof`. An existing file is only replaced with `overwrite: true`, and a download that breaks off leaves nothing behind.

### Searching the web

**`web_search`** takes a `query` and gives a list of results, each with a `title`, a `url`, a piece of `text` and a `date`. It uses the first of these that you have set up:

| Engine | What to set |
| --- | --- |
| `brave` | `BRAVE_API_KEY` |
| `tavily` | `TAVILY_API_KEY` |
| `exa` | `EXA_API_KEY` |
| `searxng` | `SEARXNG_URL`, the address of a server of your own |

```yaml
- type: tool
  name: find
  provider: web_search
  params:
    query: "python parse duration string {{{input.error}}}"
    max_results: 5
```

With `engine: exa` a document asks for a certain one. If none is set up, you get DuckDuckGo's short answers, which know what a thing is but don't search the web, and have nothing to say to most questions. **`web_fetch`** reads the main text of a page that you have found.

Some models look things up by themselves. A prompt with `provider: perplexity` can search the web while it answers, and its sources are in `meta.citations`, each with a `title` and a `url`. The model decides whether it searches. If it didn't, the list is empty.

## Computing a value

You met **`cel`** in chapter 4, where it answered yes or no. It can answer with anything, so it is also the tool for picking from a list. These are the numbers of all open issues:

```yaml
- type: tool
  name: open_numbers
  provider: cel
  params:
    expr: >-
      state.prime.issues.value
        .filter(i, i.state == 'OPEN')
        .map(i, i.number)
    schema:
      type: array
      items: {type: integer}
```

`filter` keeps the entries for which the question is a yes, `map` makes something new of each. The `schema` is a check of the result, and you can leave it out. Don't give a model work like this. It is slower, it costs money, and now and then it forgets an entry.

## Handing over a whole task

A prompt is one question and one answer. Some work isn't like that: read the code, change it, run the tests, look at what failed, try again. The **`agent`** tool gives such a task to a coding agent, Claude Code or pi, which you have installed and are logged in to:

```yaml
- type: tool
  name: repair
  provider: agent
  timeout_ms: 1800000
  params:
    engine: claude_code
    cwd: {from: input.repo}
    prompt: |
      Make the failing tests pass without changing a test.

      The plan:
      {{{prime.plan.value}}}
    tools: [Read, Grep, Edit, Write, "Bash(pytest:*)"]
    result_file: result.json
    result_schema:
      type: object
      properties:
        summary: {type: string}
        tests_pass: {type: boolean}
      required: [summary, tests_pass]
```

For Circuitry, half an hour of work is one step. `timeout_ms` is the longest it may take, here 30 minutes. With `result_file`, the agent has to write its result as JSON into that file, in the form of the `result_schema`, and that is the value of the step. If the file is missing or wrong, the agent is told so and gets one more chance. Without a `result_file`, the value is the last thing the agent said. What the session cost, and where its transcript is, is in `meta`.

**The agent is not locked in.** It works with your permissions, and `cwd` is only where it starts. `tools` is what holds it back: this one can read, edit and write files, and run `pytest`. For Claude Code a list like this is complete, and whatever isn't on it is denied. But `pytest` runs the code that the agent has written, and that code can do whatever you can: start programs, delete files, use the network. So the list keeps the agent on its task. It doesn't lock it in. The names are the engine's own (pi writes `read` and `edit`). The [page about this tool](../plugins/agent.md) has the rest, and is worth reading before you let one work on something that matters.

When should you use an agent, and when several steps? You can watch steps, repeat them one by one, and send them to different models. An agent finds its own way, and you see the end of it. This book builds its agent from steps. In chapter 8, a loop will patch the code until the tests pass.

## Asking you

Some things you want to decide yourself: whether a reply is good enough, or whether something may go out. The **`ask`** tool puts the question to you, and the run waits for your answer:

```yaml
- type: tool
  name: go
  provider: ask
  params:
    question: What should happen with this reply?
    details: {from: prime.reply.value}
    options: [send, change, stop]
```

```
─────────────────────────────────────────────────────────────────────
                                                       reply.yml › go

 │ Thank you for the report! A duration with two units,
 │ such as 1h30m, isn't understood yet. We'll look at it.

 What should happen with this reply?

 ❯ 1. send
   2. change
   3. stop

─────────────────────────────────────────────────────────────────────
 ? Waits for You · 0s   the run is paused
 enter Choose  ↑↓ Move  esc Later  ctrl+c Stop the Run
```

The last line says which keys work. Enter chooses `send`, and one line stays of the question:

```
? go → send
```

The value of the step is your answer, here `send`, and a later step can go one way or another by it. That is what chapter 7 is about. You needn't stay at this terminal. `esc` puts the question off. `cof answer` shows in any other terminal what waits, and you can answer there. You can even close the first one: the question stays open.

If you want to know several things, make it a form. Every entry in `fields` is a question of its own, and `when` leaves one out if an earlier answer makes it needless:

```yaml
- type: tool
  name: review
  provider: ask
  params:
    title: The reply to the issue
    details: {from: prime.reply.value}
    countdown: 20m
    fields:
      what:
        question: What should happen with it?
        options: [send, change, stop]
        default: stop
      note:
        question: What should be different?
        when: "what == 'change'"
```

The value then has the entries `what` and `note`. With a `countdown`, the run doesn't wait for ever. After 20 minutes without you, the `default` is the answer.

And if nobody is there from the beginning? `cof run --no-ask` takes the defaults at once, and doesn't start if a question has none. `--answers` takes the answers from a file. The [page about this tool](../plugins/ask.md) has the rest: numbers, dates and files, lists to choose from, and who else could answer.

## Other people's tools

*MCP* is a common way for services to offer tools to programs that work with models. If there is an MCP server for something, the **`mcp`** tool can use it. Name the server in your configuration:

```json
{
  "runtime": {
    "plugins": {
      "mcp": {
        "servers": {
          "tracker": {
            "command": "npx",
            "args": ["-y", "our-tracker-mcp"]
          }
        }
      }
    }
  }
}
```

A server with a `url` instead of a `command` is reached over the internet. In the document, only the name appears:

```yaml
- type: tool
  name: ticket
  provider: mcp
  params:
    server: tracker
    tool: create_ticket
    arguments:
      title: {from: prime.drafts.title.value}
      labels: {from: input.labels}
```

To find out what a server offers, use `operation: list_tools` instead of `tool`.

## Databases

**`postgres`** and **`surrealdb`** send a query to a database and give you the rows:

```yaml
- type: tool
  name: earlier
  provider: postgres
  params:
    mode: query
    sql: |
      SELECT number, title FROM issues
      WHERE error = %(error)s
    params:
      error: {from: prime.facts.value.error}
```

Values go under the inner `params`, never into the text of the query. The address is in your configuration, the password in the environment.

The names are used twice, which is confusing. There are also *runtime plugins* called `postgres` and `surrealdb`. Those are switched on in the configuration and write down what every run does, without any step. A tool works for the document, a runtime plugin watches it. Chapter 16 is about the second kind.

## The agent so far

The agent can now look before it speaks. After the drafts comes a tree of two tools, and then a prompt that reads what they found:

```yaml
- type: dynamic
  name: context
  flow: tree
  effects:
    - type: tool
      name: search
      provider: ripgrep
      params:
        args:
          - --line-number
          - --context=8
          - --fixed-strings
          - --
          - {from: prime.facts.value.error}
          - "."
        cwd: {from: input.repo}
        allow_nonzero: true

    - type: tool
      name: history
      provider: git
      params:
        args: [log, --oneline, "-5"]
        cwd: {from: input.repo}

- type: prompt
  name: plan
  template: |
    Plan the repair of a bug, for the engineer who will do it.
    At most three steps, one line each. Name the function and
    the line to change. Write no code.

    Issue: {{input.issue}}

    Where the error comes from:
    {{prime.context.search.value}}

    The last commits:
    {{prime.context.history.value}}
```

`--context=8` adds the eight lines before and after each hit, so that the model sees the function and not only the line. The whole document, with the plan at the end of the summary, is [`examples/05-tools.yml`](examples/05-tools.yml).

```bash
cof run triage.yml -e repo=durations \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

Now it matters which model you ask. The small one has done well so far. Its plan begins like this:

```
1. Function: parse_duration, line 12: Change the error message
to "invalid duration format" to distinguish from invalid units.
```

It has the right function, a real line, and the tone of somebody who knows. It would repair nothing. The same document with a larger model on the same laptop (`--model qwen4`):

```
1. Line 10: change the pattern so it matches one *or more*
`\d+`+unit pairs anchored over the whole string (repeat the
group, collect all matches), instead of exactly one pair.
2. Lines 13–14: replace the single `match.groups()` unpack with
a loop over every number/unit pair returned in step 1, summing
`int(number) * SECONDS[unit]`.
3. Run the tests added in `c8f46be` ("Test durations with two
units") plus the existing `90m` case, to confirm the single-unit
path is unchanged.
```

That is the repair. It took 33 seconds instead of 8. You don't have to choose one model for everything, though. Chapter 11 gives each step its own, and chapter 13 lets Circuitry choose.

For now, feed the agent bugs only. An issue without an error message leaves `facts.error` empty, and `rg` finds an empty text in every line of every file. In chapter 7 the agent learns to look at the kind first.

## What goes wrong

**The search finds nothing, and nobody notices.** With an earlier wording of `facts`, a model copied "invalid duration." with the period that ends the sentence. That text is nowhere in the code. `allow_nonzero` let the step pass, as it should, and the plan was made without the code. That is why `facts` now says "without a final period". When a plan is strange, look at what its prompt was made of.

**A tool for text work.** Summaries, titles and translations are for a prompt. A tool is for what a model can't do: look things up, change things, count.

**An argument isn't what you wrote.** YAML reads `off` as a truth value, `1.10` as the number 1.1 and `-0` as 0. Put quotation marks around such arguments. `cof check` warns you:

```yaml
# ⚠ YAML reads off as false
- type: tool
  name: no_color
  provider: git
  params:
    args: [config, color.ui, off]
```

**A parameter that the tool doesn't have.** You write `methd` for `method`, or you give `notion` a `title` because it sounds right. Circuitry knows what each tool takes, and `cof check` compares:

```
Invalid
 - effects[0]: the tool 'notion' needs 'properties', a mapping,
   in mode 'create_page'.
Warning: effects[0]: the tool 'notion' has no parameter 'title':
it is ignored. In mode 'create_page' it takes 'mode', 'parent_id',
'data_source_id' and 'properties'.
```

What the tool would refuse is an error, and the run doesn't begin. What it would only ignore is a warning. Values that are filled in later, with `{from: ...}` or `{{...}}`, can't be checked before there is a run. To see what a tool takes, ask for `cof info tool:notion`.

**A document from somebody else asks for permission.** A document that you run by its path may use every tool. One from a library has to ask you first, and names what it wants to do. Chapter 12 explains it.

## In short

- A `tool` step does what a model can't. `provider` names the tool, `params` is what it needs.
- `{from: <path>}` hands over a value, `{{{...}}}` a piece of a text.
- A program that ends with something other than 0 fails the step, unless you say `allow_nonzero: true`.
- `parse: json` gives you fields instead of text.
- `ask` waits for your answer. Give a question a `default` if the document should also run without you.
- Whatever a model or a stranger wrote is a value for a program, never an option and never a command.
