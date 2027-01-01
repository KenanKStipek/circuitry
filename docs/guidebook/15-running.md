# Running

So far you have typed every run by hand, and read the result on the screen. At the end of this chapter a script gives the agent an issue from GitHub and keeps what comes out. You can use the result of a run in a program of your own, work with Circuitry without remembering its options, and have a model write the first draft of a document.

## Getting things in

You know `-e`, which gives a document one input. For a word or a number that is all you need. The text of an issue is another matter. It has several lines, quotation marks, and often backticks, and in a command line all of these mean something. Between double quotes, your shell takes what stands in backticks for a command, and runs it. So don't paste a text that somebody else has written into a command line. Put it into a file.

`--state` takes a file with the inputs in it, as JSON:

```json
{
  "repo": "durations",
  "issue": "1h30m is refused\n\nparse_duration fails on ...",
  "labels": ["parser"]
}
```

```bash
cof run triage.yml --state issue.json
```

You can use both. Where the file and `-e` name the same input, `-e` wins. So the file can have what stays the same, and the command line what you want to try:

```bash
cof run triage.yml --state issue.json -e repo=../other
```

`-e` also takes a list or an object, if you write it as JSON: `-e 'labels=["parser", "urgent"]'`. An input that is declared as a `string` stays the text that you typed, even if it looks like a number.

## Getting things out

On a terminal, a run ends with its result: the outputs, if the document has an interface, and otherwise the value of the last step. A long value is cut off after 40 lines. That is for you. A program needs something else, and there are three ways to get it.

**The whole state, in a file.** `--out run.json` writes it at the end, also when the run has failed. This is the one to use when in doubt. Everything is in it, and you can look again tomorrow.

**The whole state, on the spot.** If the output of `cof run` goes to another program and not to a terminal, it prints the state as JSON, without being told. `--json` says so for certain:

```bash
cof run agent/tests.yml -e folder=durations --json |
  jq .prime.passed.value
```

```
false
```

`jq` is a small program that picks something out of JSON. The path is the one that you know from the document, with a dot in front. `--verbose` beside it is fine: its lines go to standard error, so `jq` doesn't get them.

**Only the last value.** `--tail` gives another program, or a file, the value of the last step and nothing around it. What `--verbose` prints goes to standard error with it, so the other program gets only the value. On a terminal, `--quiet` leaves out the rest, too. That suits a document that ends with a text:

```bash
cof run title.yml -e issue="1h30m is refused" --tail --quiet
```

**Did it work?** The exit code says so, as with every program: 0 if the run succeeded, 1 if it failed. In JSON, a failed run gives you no state, but this:

```json
{
  "ok": false,
  "error": "missing required input 'folder' declared in ...",
  "warnings": [],
  "state_out": null
}
```

A run that saves its state with `--out` prints the same when it succeeds, with `"ok": true` and the name of the file. With `--quiet`, it prints nothing then.

So a script should look at the exit code first, and then at the values. What had been done before the failure is in the file, if you asked for one with `--out`. If the run didn't even begin, as here, the file stays as it was, and `state_out` is `null`.

"Succeeded" means that every step has done its work. It doesn't mean that you like the result. A run in which the agent has tried three times and not repaired the bug has succeeded too, and `prime.repair.value.passed` is `false`.

## An issue from GitHub

Now put it together. The agent wants the text of an issue, its labels, and a list of the other open issues. GitHub has all of it, and its program `gh` prints it as JSON. This is `issue.sh`:

```bash
#!/bin/sh
# Give the agent one issue from GitHub:  sh issue.sh 7
set -eu
repo=durations
number=$1
shift
mkdir -p runs

(cd "$repo" && gh issue view "$number" \
  --json title,body,labels) > "runs/$number.issue.json"
(cd "$repo" && gh issue list --limit 200 \
  --json number,title) > runs/open.json

jq --argjson number "$number" --slurpfile open runs/open.json '{
  issue: "\(.title)\n\n\(.body)",
  labels: [.labels[].name],
  open: [$open[0][] | select(.number != $number)
    | "\(.number): \(.title)"]
}' "runs/$number.issue.json" > "runs/$number.in.json"

cof run triage.yml --state "runs/$number.in.json" \
  -e repo="$repo" --out "runs/$number.json" --quiet "$@"
jq -r .prime.summary.value "runs/$number.json"
```

`gh` writes two files, `jq` makes one of them with the names that the agent's interface has, and `cof` reads that one. The issue itself is on the list of open issues, too. `select` takes it out, or the agent would find that it has been reported before. `set -eu` ends the script when one of its lines fails, so the last one is only reached after a run that succeeded.

The text of the issue goes from file to file, and no shell ever reads it. What a model makes of it is another matter, as chapter 12 says, so read the issue before you hand it over.

For this you need `jq`, and a repository on GitHub. Write its folder in the place of `durations`:

```bash
gh issue view 7
sh issue.sh 7 --profile laptop
```

What you write after the number goes to `cof run`. After a minute, with the profile from chapter 11, there it was:

```
Duration Parsing Fails for 1h30m
Kind: bug
Error: invalid duration
Reported before: 103
Reported before: 121
...
```

The change below that passed all four tests. And the folder `runs` now holds, for each issue, what the agent was given and all that it did. You will be glad of that when somebody asks why.

## The same run again

`cof run --last` repeats the last run, with all its options, when you are in the same folder. It is what you need while you work on a document: change a line, `cof run --last`, look. Beside it, you can say where the run is saved and how it is shown, with `--out` or `--tail` for instance. An option that would make it another run, such as `-e` or `--model`, is an error. For that, type the command out.

A run from last week is harder. Who knows which profile it had, or whether somebody has changed that since? The state knows. If a run had a profile, its content is in the state, and you can use it again:

```bash
cof run triage.yml --state runs/9.in.json \
  --profile-from-state runs/7.json
```

This gives issue 9 to the same models that issue 7 had, even if `laptop.yml` has changed or is gone.

## When nobody is there

`sh issue.sh 7` also works when a timer starts it, at night. Four things are different then:

- **Nobody answers a question.** A document that needs a yes stops the run. Say it in advance, once, with `cof trust` (chapter 12).
- **Nothing is where you think.** A timer such as `cron` starts in your home folder and knows few programs. Begin the script with a `cd` to its folder, and set the `PATH` so that `cof`, `rg`, `git`, `gh` and `jq` are on it.
- **Your terminal's variables are missing.** Put the keys for your models into `~/.config/circuitry/.env` (chapter 11). They are found from everywhere.
- **Nobody reads along.** Look at the exit code, and send yourself a message if it isn't 0. The next chapter shows how a run can tell others what it does.

There is a fifth, and it is the important one: nobody has read the issue. This agent isn't made for that. It lets a model plan searches outside of any container. Chapter 20 builds one that can be left alone.

## How much is too much

A model that is slow today, a list with nine hundred lines, a planner that never finds enough: a run can take longer than you thought, and cost more. So say in advance how much is too much:

```bash
cof run triage.yml --state issue.json \
  --max-time 30m --max-tokens 200000 --out run.json
```

After half an hour, or after 200,000 tokens, the run stops as after Ctrl-C. What is running is ended, the `finally` runs, and the state is saved. The error says which limit it was, and how many steps had run:

```
The run reached its limit: 30m of time (--max-time). 41 steps had run.
Go on with --resume and a higher limit.
```

The exit code is 124 then, so that a script can tell this from a failure. If the work so far was worth it, the run can go on from there (chapter 17).

A limit for every run belongs in your configuration:

```json
{
  "runtime": {
    "limits": {"time": "2h", "tokens": 1000000, "cost_usd": 5}
  }
}
```

A document can have the same block under `runtime`, and the smallest limit counts. So a document can ask for less than you allow, and never for more.

**What a limit can't see.** `cost_usd`, or `--max-cost`, counts dollars. But few services say what a prompt has cost: `perplexity`, and the coding agents `pi` and `claude_code`. The run warns you when it uses a model without a price, and then `tokens` is the better limit. Tokens and dollars are counted when a step has ended. If four prompts are being written at that moment, theirs come on top.

## Before you spend anything

Some commands tell you about a document without running it. `cof check` you know. `cof info` shows the inputs of a document from the library, and `cof score` how hard its prompts are (chapter 13). `cof run --dry-run` goes through the document without a model and without tools, and shows which prompts it would send. Chapter 18 is about that.

All commands with all their options are in the appendix, [Commands and options](options.md). On your screen, `cof run --help` prints those of one command, and `cof man run` opens its page in the manual.

## The terminal UI

If you'd rather choose than type, `cof tui` opens Circuitry as a set of screens in your terminal. It needs one more package. If you have installed `cof` as in chapter 1, the first line adds it:

```bash
pipx inject circuitry-cof textual
cof tui
```

Each screen has a number, and that number is its key:

| Key | Screen | What you do there |
| --- | ------ | ------------------ |
| `1` | Library | look for a document, read its interface, start it |
| `2` | Run | fill in the inputs, choose a model, watch the run |
| `4` | Runs | look through the state of a run that is over |
| `5`, `6` | Doctor, Settings | see what is missing, and where each setting comes from |
| `7` | Validate | check a document |
| `8` | Chat | have a document written |
| `9` | Profiles | choose a model for each step from a list |

(3 is still empty.) `Ctrl-N` moves to the next field, `Ctrl-R` starts the run, `q` goes back, and `?` shows the keys of the screen that you are on.

On the screen Run, every input of the interface gets a field, with its description. That is one more reason to write descriptions. While the document runs, you see its steps as a tree, each with a mark for waiting, running, done or failed.

For looking at a state, the screen Runs is better than `jq`. `o` opens a file, such as `runs/7.json`. Go through the tree, and on the right is the value of the entry that you are on, with its model, its tokens and its time. `y` copies the path, ready for a template.

The [page about the terminal UI](../tui.md) describes each screen.

## Having a document written

A model can write documents, too. Circuitry's library has one for this, `agents/wizard`, and two commands run it. `cof gen` takes a name and one sentence:

```bash
cof gen changelog "Read the last ten commits of the Git \
repository in a folder, and write a changelog entry of three \
sentences for the users of the program."
```

```
Generated: changelog.yml (checked: Valid)
wizard  I built a two-step chain: the git tool reads the last ten
commits (subject and body, no merge commits) from the folder you
pass as `folder`, and one prompt turns them into a changelog entry
of exactly three sentences for users. I assumed that ...
```

It wrote `changelog.yml`, 64 lines with an interface and comments, and says what it has assumed. This was our larger model, and it took twenty seconds. The small one didn't manage it: there was an error and no file. `cof gen` never writes a document that isn't valid. The wizard has its own check, too: it gives a draft with errors or warnings back to the model, three times at most. If a warning is left after that, you see it above the line `Generated`.

If you want to decide something yourself while the document runs, say so in the sentence: "I read the entry and say what to change until it's good." The document then [asks you](05-tools.md#asking-you) and waits for your answer.

Valid isn't the same as good. We ran it on our repository, which has two commits, one with the function and one with its tests:

```
This update adds support for parsing durations using two different
units, making it easier to input and work with time spans. The
program now includes improved handling of duration data, enhancing
its functionality for users who manage time-related information.
No other user-facing changes were made in this release.
```

The first sentence is wrong. Our program can't read a duration with two units. The second commit has only added tests for it, and they fail. That was the small model, but the larger one also wrote that two units work now. And the prompt in the document says it clearly: "State only what the commits support. Invent nothing." The step before it shows why it went wrong:

```yaml
    provider: git
    params:
      args:
        - log
        - "--max-count=10"
        - "--no-merges"
        - "--no-color"
        - "--date=short"
        - "--pretty=format:%h %ad %s%n%b"
```

It fetches the messages of the commits, and not what they have changed. All that the model got to see was "Parse durations" and "Test durations with two units", and the second one sounds like something new. You have seen this before, in chapter 1: look first at what the model really got. So take what you get as a draft. Read every step, repair it, and check it with `cof check`. And read what the tools do before you run it. You run this file by its name, so nobody will ask you about it.

If you can't say in one sentence what you want, use the other command. `cof wizard` is a conversation. The model can ask you something before it writes, and you answer until it is done:

```bash
cof wizard --goal "Write a changelog" --out changelog.yml
```

It decides by itself whether it has to ask. From these three words our larger model made a document of 197 lines, without a question. It gets pull requests from GitHub, and adds a text to a file. We had said nothing about either. The screen Chat of the terminal UI holds the same conversation and shows you the draft beside it, so there you see earlier what you are getting.

## The agent so far

The documents haven't changed. New is the script [`examples/issue.sh`](examples/issue.sh), which brings the agent an issue and keeps the record of the run. You start it once for each issue, and look at what it prints.

## What goes wrong

**Two agents at the same time.** Each makes its copy of the repository in `../agent-bench`. We started two runs at once. The second one couldn't make its copy, because there was one already. Then its `finally` cleaned up, and removed the copy of the first one, in the middle of its tests. Both runs failed:

```
fatal: '../agent-bench' already exists
fatal: '../agent-bench' is not a working tree
```

Run this agent on one issue after the other. When a document has to run beside itself, every folder and file that it writes needs a name of its own. In chapter 20 the agent gets one.

**A script reads what is meant for people.** The text that `cof run` prints on a terminal can change with every version. The state is made for programs, and the page on [stability](../stability.md) says which of its paths stay. Use `--out` or `--json`.

**A script prints `null`.** The run failed, and the script went on. The state of a failed run is a file like any other, and `jq` prints `null` for what isn't in it. Ask for the exit code before you read on, or use `set -e` as above.

**The secret comes back.** The options of every run are kept for `--last`, in the file `last-run.json` beside your configuration. Circuitry leaves out what it recognizes as a key or a password by its name, and `--last` then refuses to run. Don't count on that. A secret doesn't belong after `-e` at all (chapter 12).

**The list of issues is too short.** `gh issue list` gives 30 issues if you say nothing. That is why the script has `--limit 200`. Every program that fetches a list has such a limit somewhere, and it is seldom mentioned in the output.

## In short

- Text by somebody else goes into a file, and the file into `--state`. Never paste it into a command line.
- `--out` keeps everything. `--json` is for programs, and the terminal is for you.
- The exit code says whether the run worked. Whether the result is good, the state says.
- `--max-time`, `--max-tokens` and `--max-cost` stop a run that gets too long or too expensive.
- `cof run --last` repeats a run. `cof tui` has a screen for most things.
- `cof gen` and `cof wizard` write drafts. Read them as you'd read a stranger's document.
