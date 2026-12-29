# Configuration

A document says what to do. Your configuration says who does it: which model, where it runs, and how long it may take. At the end of this chapter you can give each step of the agent its own model without touching the document, find out why a certain model ran, and set limits for everything that runs on your computer.

## Two files

Up to now, no document in this book has named a model. The agent asks for a plan, and somebody has to answer. Who that is stands in `~/.config/circuitry/config.json`, the file that `cof setup` wrote in chapter 1. Ours looks like this:

```json
{
  "default_adapter": "ollama",
  "default_model": "molmo3:8b",
  "runtime": {
    "adapters": {
      "ollama": {
        "base_url": "http://localhost:11434",
        "timeout_seconds": 600
      }
    }
  }
}
```

The first two lines say who answers when nobody says anything else. An *adapter* is the part of Circuitry that talks to one source of models. There are more than thirty of them, for programs on your computer such as Ollama and LM Studio, and for providers such as OpenAI and Anthropic. The [catalog](catalog.md#adapters) lists them all.

Under `runtime.adapters`, each adapter can have settings of its own: where it is, how long it may take. Settings for tools go under `runtime.plugins`, as you saw in chapter 5, and the library is under `runtime.library` (chapter 10).

So the question is in one file, and who answers it in another. The document that ran on your laptop this morning runs at a provider this afternoon, and nobody has edited it. You can also give it to somebody who has other models.

**Keys are not in this file.** The adapters read them from the environment, `OPENAI_API_KEY` for instance. If you don't want to set them in every terminal, put them into a file `.env` beside `config.json`, one `NAME=value` on each line. `cof` reads it when it starts. It should be readable for you alone: `chmod 600 ~/.config/circuitry/.env`.

`cof doctor` shows which files count, and which models and tools can be reached. `cof list --models ollama` asks an adapter what it can offer.

## Where a setting comes from

A setting can stand in several places, and the later ones in this table win:

| Place | What it is for |
| --- | --- |
| your configuration | what is right for this computer |
| `circuitry.config.json` in the folder where you run `cof` | what is right for this project |
| the environment, `CIRCUITRY_MODEL` for instance | one terminal, or a server |
| the document itself | what this document needs |
| a profile | one way to run it |
| the command line, `--model` for instance | this one run |

The files are laid over each other. If the project's file has only a `default_model`, everything else is still from yours. With `--config other.json`, that file takes the place of both.

A project's file came with the project, perhaps from somebody you don't know. So it counts only after you have agreed to it with `cof trust`, and until then `cof run` tells you that it was skipped. Chapter 12 says why.

Every run prints at the top which files it has used:

```
Config: .../.config/circuitry/config.json (global)
```

## Which model answers?

`--model qwen4` gave the whole agent the larger model in chapter 5. It planned a real repair, and it also wrote the title, which the small one does as well, and sooner. What we want is a large model for the hard steps, and a small one for the rest.

A step can name its own model:

```yaml
- type: prompt
  name: title
  model: molmo3:8b
  template: |
    Write a title for this issue, at most eight words.
    Reply with the title only.

    Issue: {{input.issue}}
```

That works, and whoever gets your document now needs `molmo3:8b`. Write a model into a document only if the document is wrong without it. For everything else there are *profiles*. A profile is a file that says how to run a document, in a folder `profiles` beside it. This is `profiles/laptop.yml`:

```yaml
adapter: ollama
model: qwen4
inputs:
  repo: durations
effects:
  facts:
    model: molmo3:8b
  drafts.title:
    model: molmo3:8b
  drafts.reply:
    model: molmo3:8b
```

```bash
cof run triage.yml --profile laptop --out run.json \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

The run uses `qwen4`, except for three steps. These are named by their paths, without the `prime` in front. The facts, the title and the reply took 6 seconds with the small model, and 11 when the large one did it all. The plan and the repair still come from the large one. And `repo` doesn't have to be typed any more.

Now there are many places that name a model, and for each step one of them wins. Read the figure from the top. The first one that names a model has the word:

![Nine places can name a model. For each step, the first one from the top that does so wins.](../assets/guidebook/which-model.svg)

The order has a reason. At the top is what somebody said about this one step. Below that is what somebody said about this one run. Then comes the document, then your files, and at the very end the adapter's own idea. So `--model` doesn't change a step that names its own model. That step has said that it isn't like the others. A profile can change it.

You needn't work this out by hand. The state has it:

```bash
jq .prime.facts.meta.model run.json
jq .runtime.effective_settings.sources.model run.json
```

The first is the model that answered. The second is who chose the model of the run: `cli`, `profile`, `orchestration` (the document), `config` or `default`.

**The documents that a document calls** run with the settings of the run. A `model` at the top of `agent/bug.yml` counts when you run that file, and not when `triage.yml` calls it. A profile can't name a step in there: it knows the steps of the document that you run, and those only. What it can do is name a model for the call:

```yaml
effects:
  repair:
    model: qwen4
```

`repair` is a `use`, so every prompt in `repair.yml` runs with `qwen4`, and in the documents that it calls, too. A step that names its own model keeps it. This beats `--model`, and `meta.model_reason` of those prompts is `profile`. It works for `provider` in the same way.

`laptop.yml` does it the other way round. It names the large model for the run and the small one for the exceptions, because nearly all the hard steps are in the documents that are called.

## What else a profile can do

`inputs` are values that you'd otherwise pass with `-e`, and `-e` still wins. `out: runs/laptop.json` saves the state there. A step's entry can also have a `provider`, which is the adapter for this step. And `enabled: false` switches a step off:

```yaml
effects:
  repair:
    enabled: false
```

With this as `profiles/plan-only.yml`, `--profile plan-only` makes the agent stop after the plan. The step `repair` is in the state, with an empty value, and `meta.disabled` is `true`. If you switch off a group or a `use`, everything in it is off.

It is a good switch for a reflector, too. With `research: {enabled: false}` in a profile beside `agent/research.yml`, that document runs without asking anybody for a plan. It then finds nothing, and says so. In a document that has other steps to fall back on, it is a way to get the same run every time.

A path that doesn't exist is an error, with a list of the ones that do:

```
Error: Profile 'laptop' references unknown effect path(s):
look.bug.plan. Valid effect paths: drafts, drafts.reply,
drafts.title, facts, look, look.bug, look.plan, look.research,
repair, summary
```

The [page about profiles](../profiles.md) has the rest.

## More time

A model may write for as long as it likes. A prompt fails only when nothing comes any more: when there is no word for five minutes, or for ten minutes at the start, because a large model on your own computer has to be loaded first. With `pi` and `claude_code` it is half an hour, since they say nothing while their model thinks. Even that can be too short:

```
nothing came for 10 minutes. To wait longer, set
`runtime.adapters.ollama.timeout_seconds`: it limits the
whole call instead.
```

How fast a computer is, a document can't know. So this limit is in the configuration, one for each adapter, as `timeout_seconds`. It is for the whole answer, from the question to the last word, so make it generous. `cof setup` does that for the models on your computer. The `timeout_ms` of a prompt can only make it shorter.

For tools it is the other way round. They get five minutes, and the `timeout_ms` of a step can be shorter or longer than that. For another limit than five minutes, set `timeout_seconds` under `runtime.tools`.

## Two of the same kind

Say that you have a second computer with a larger graphics card, and Ollama runs there, too. Give it a name of its own, an *alias*:

```json
{
  "runtime": {
    "adapters": {
      "workshop": {
        "adapter": "ollama",
        "base_url": "http://workshop.local:11434",
        "timeout_seconds": 1200
      }
    }
  }
}
```

`adapter` says which adapter it really is, and everything else is its own setting. From now on, `workshop` stands beside `ollama` and `openai` wherever an adapter can be named: in a profile, after `--adapter`, in `provider_fallbacks`.

With an alias, you can also use two accounts at one provider. `api_key_env` says in which variable the key is:

```json
{
  "runtime": {
    "adapters": {
      "groq_team": {
        "adapter": "groq",
        "api_key_env": "GROQ_TEAM_KEY"
      }
    }
  }
}
```

**A subscription instead of a key.** If you use Claude Code or pi, you are logged in there already. The adapters `claude_code` and `pi` send a prompt through these programs, with that login. The program's own tools are switched off for this, so a prompt stays a prompt. (The *tool* `agent` from chapter 5 is the other way to use them, with their tools.) The reference has [their settings](../orchestration-reference.md#coding-agent-cli-adapters-pi-and-claude_code).

## Limits for everything

**What may run at all.** `enabled_tools`, `enabled_adapters` and `enabled_plugins` are lists of names. If a list is there, nothing else can be used, by any document:

```json
{
  "enabled_adapters": ["ollama"],
  "enabled_tools": ["cel", "regex", "ripgrep", "git", "fs"]
}
```

With this, a document that names another adapter doesn't run. And `cof check triage.yml` now tells you that the agent wants `gh` and `pytest`, which aren't on the list. A project's file can make your lists shorter, and not longer.

**How much at once.** The `max_concurrency` of a tree or a loop is for that one group. If trees are in trees, that multiplies. `runtime.max_concurrency` is one limit for the whole run, with all the documents that it calls:

```json
{
  "runtime": {
    "max_concurrency": 4,
    "concurrency_groups": {"gpu": 1}
  }
}
```

At most four prompts and tools work at the same time here. The second line makes a queue for something of which you have only one. A step with `group: gpu` waits until no other step of that group is running.

**How much a run may use.** `runtime.limits` stops every run that takes longer, or uses more tokens or dollars, than you say there. Chapter 15 shows it.

**How much a tool may bring back.** A tool fails if it brings back more than 10 MB (chapter 5). `max_output_mb` is another limit, for all tools or for one:

```json
{
  "runtime": {
    "plugins": {
      "max_output_mb": 20,
      "git": {"max_output_mb": 100}
    }
  }
}
```

If a step has its own `max_output_mb`, that one counts. Only a document from a library can't go over what your configuration says. The reference has [the whole rule](../orchestration-reference.md#tool-output-limit).

## When nobody chooses

If no place names a model, the adapter uses its own default. For Ollama and most programs on your computer that is `llama3.1:8b`, and for a provider a model that it serves today, listed in the [catalog](catalog.md#adapters). These defaults change with new versions of Circuitry, because providers retire their models. The same document can then give other answers, at other prices. If that matters, name the model in your configuration.

## The agent so far

The agent's documents haven't changed. What is new is [`examples/profiles/laptop.yml`](examples/profiles/laptop.yml), which you have seen: the small model for the facts and the drafts, the large one for the rest. If you have a key for a provider, write a second profile with another `adapter` and other models, and compare the two runs.

One run is no comparison, though. Chapter 13 goes a step further, and lets Circuitry choose the model for each prompt by how hard it is.

## What goes wrong

**The model of one provider goes to another.** A step says `provider: openai`, and your `default_model` is `molmo3:8b`. The default is for every adapter, so OpenAI is asked for a model that it has never heard of. Name both: `provider: "openai:gpt-6-luna"` is the adapter and its model in one.

**`--model` seems to do nothing.** The step names its own model, or a profile does it for the step. `meta.model_reason` is `explicit` then. A profile's model for a step that calls another document beats `--model`, too, for the prompts in that document, and the reason is `profile`. Change it in the profile.

**The document is tied to your computer.** With `adapter: ollama` and `model: molmo3:8b` at the top, nobody else can run it as it is, and `runtime.adapters` with your addresses in it makes it worse. All of this belongs in your configuration or in a profile.

**The project's settings don't count.** Look at the `Config:` line. `(project, not trusted — skipped)` means that nobody has agreed to the file yet, or that it has changed since.

**The run doesn't start because something is missing.** `cof run` looks at every adapter and tool that the document names before the first step (chapter 6). A key for a model that isn't used today can stop you that way. `on_error: skip` on the steps that need it says that they are optional. `--skip-preflight` leaves the check out, for the times when you know better.

## In short

- A document says what to do, the configuration says who does it.
- A profile gives single steps their own model, switches steps off, and fills in inputs, for one way of running a document.
- What is said about one step beats what is said about the run, and that beats the defaults. The state shows who won.
- Time for a model belongs in the configuration: `timeout_seconds`, for each adapter.
- `enabled_tools` and `enabled_adapters` limit every document.
