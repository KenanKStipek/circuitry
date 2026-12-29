# Prompt

A prompt asks a model something and keeps the answer. At the end of this chapter you get answers that the next step can work with: one of three words, a number, a small record with named fields. You also know how to share text between prompts, show a model a picture, and say how it should answer.

## An answer with a form

The first step of `triage.yml` asked for one word: bug, feature or question. The model said `Bug`. Another one says `bug`, or `This looks like a bug.` You read all three without noticing the difference. A program doesn't, and in chapter 7 a program will decide by this word what happens next.

So ask for more than text. Here is `triage.yml` again, with a first step that has to answer in a form:

```yaml
effects:
  - type: prompt
    name: facts
    prompt_type: json
    schema:
      type: object
      properties:
        kind:
          type: string
          enum: [bug, feature, question]
        error:
          type: string
      required: [kind, error]
    template: |
      Read this issue. Return ONLY a JSON object with two fields:
      "kind" is bug, feature or question.
      "error" is the error message that the program printed, or ""
      if there is none. Copy it without the name of the exception
      and without a final period.

      Issue: {{input.issue}}

  - type: prompt
    name: reply
    template: |
      Reply as the maintainer to whoever filed this issue
      (it is a {{prime.facts.value.kind}}).
      Thank them, and say that somebody will look at it this week.
      Promise nothing else. Two plain sentences.

      Issue: {{input.issue}}
```

Run it with the same issue as before, and the state has this:

```yaml
prime:
  facts:
    value:
      kind: bug
      error: invalid duration
```

The value is no longer a piece of text but a record with two fields, and a later step can read one of them: `{{prime.facts.value.kind}}`. The second field is there because we'll need it. In chapter 5 the agent searches the code for this error message.

`prompt_type: json` says that the answer is data, and `schema` says which form it must have, in the usual language for that, [JSON Schema](https://json-schema.org). You can read this one aloud: an object with two fields, `kind`, which is one of three words, and `error`, which is text. Both have to be there.

Three things happen with the answer:

1. Circuitry finds the JSON in it. Models like to put a sentence in front, or a frame of backticks around it. That does no harm.
2. It checks the JSON against the schema.
3. If the check fails, the step fails, and the run stops there. The next step never sees an answer in the wrong form.

The template describes the same form in words, and that is no repetition. Most adapters send the model only your text. (An *adapter* is the part of Circuitry that talks to one provider, such as `ollama` or `openai`.) The schema is for Circuitry, the template is for the model.

## When the form is wrong

Here is a prompt that asks for one thing and wants another. It has a schema, but its text invites an essay:

```yaml
# ✗ at run time: the text never asks for JSON
- type: prompt
  name: facts
  prompt_type: json
  schema:
    type: object
    properties:
      kind:
        type: string
        enum: [bug, feature, question]
    required: [kind]
  template: |
    What kind of issue is this? Explain your choice.

    Issue: {{input.issue}}
```

```
Run failed
Error: prime.facts: JSON schema validation failed: model
returned None (JSON could not be parsed). Check the model's
response format.
```

What the model did say is in the state, under the step's `meta.fallback_attempts`, as `raw_reply`:

```
**Issue Type:** Bug

**Explanation:**

This is a **bug** because: ...
```

A good answer to the question it was asked. So the question has to change: ask for "ONLY a JSON object", name the fields, say what to write when there is nothing to say (the `""` in our `error`), and leave out everything that invites an explanation. Keep the schema small, too. With three or four fields most models do well. With ten, the prompt is really several prompts.

Chapter 6 shows how to ask again when an answer has the wrong form, or how to ask another model.

## Yes, no, and numbers

For a single value you need no schema:

```yaml
- type: prompt
  name: has_version
  prompt_type: boolean
  template: |
    Does this issue name the version of the library that was used?
    Answer yes or no.

    Issue: {{input.issue}}

- type: prompt
  name: severity
  prompt_type: number
  template: |
    How bad is this bug, from 1 (cosmetic) to 5 (data is lost)?
    Answer with the number only.

    Issue: {{input.issue}}
```

For our issue, the model answers `No.` and `4`. The values are `false` and the number 4, and the words that the model used are in `meta.answer`.

| `prompt_type` | The value | How strict |
| --- | --- | --- |
| `text` | what the model wrote | not at all; this is the default |
| `boolean` | `true` or `false` | the answer must begin with yes or no, true or false |
| `number` | a number | the answer must be the number and nothing else |
| `json` | what the `schema` says | the answer must contain JSON that fits |

`Yes, because the message says so` is `true`. `Maybe` fails the step, and so does `about 42`: Circuitry doesn't guess which number was meant. There are also the types `object` and `array`. They do what `json` does, and tell a reader what to expect.

A type is a promise about the form of an answer, not about its truth. We added "I have durations 0.4.1" to the issue and asked `has_version` again. The same small model still said `No.`, three times out of three. That is a perfect `false`, and it is wrong. A larger model said yes. If a decision hangs on an answer, try the prompt on a few issues where you know what is right.

## Text that several prompts share

The reply has a tone, and soon other prompts will need the same one. Write it down once, under `prompts`, and put it where you need it with `{{> name}}`:

```yaml
prompts:
  voice: |
    Write short, plain sentences, without exclamation marks.
    Promise nothing beyond what you are told to say.

effects:
  - type: prompt
    name: reply
    template: |
      {{> voice}}

      Reply as the maintainer to whoever filed this issue.
      Thank them, and say that somebody will look at it this week.
      Two sentences.

      Issue: {{input.issue}}
```

The text goes in as if you had written it there, and it can have braces of its own. A name that doesn't exist is an error of `cof check`. About `{{input.isue}}`, on the other hand, nobody will warn you (chapter 4 says why).

Long texts are easier to edit in files of their own. Write a path instead of the text, as seen from the document's folder:

```yaml
prompts:
  voice:
    file: prompts/voice.md
```

This also works for a step's `template: {file: prompts/reply.md}`. The file has to be in the document's folder or in the project around it.

## Roles, and pictures

Most models know two kinds of text: instructions from whoever built the program, and messages from whoever uses it. If you want to keep them apart, write `messages` instead of `template`:

```yaml
- type: prompt
  name: title
  messages:
    - role: system
      content: |
        You write titles for issues of a Python library.
        You reply with the title and nothing else.
    - role: user
      content: |
        Write a title for this issue, at most eight words.

        {{input.issue}}
```

```
prime.title.value
parse_duration Fails for 1h30m, Works for 90m
```

`role` is `system`, `user` or `assistant`, and each `content` is a template. A prompt has a `template` or `messages`, never both.

Don't rely on the system message alone. When the user's message was only the issue, without the first line, the same model forgot about titles and began to help: "The `parse_duration` function is expecting a duration in a specific format." Say what you want where the text is.

Somebody files an issue with a screenshot and no text. If your model can see, attach the picture:

```yaml
- type: prompt
  name: screenshot
  assets:
    - kind: image
      ref: "{{{input.screenshot}}}"
  template: |
    Which error message does this screenshot show?
    Answer with the message only.
```

```
prime.screenshot.value
ValueError: invalid duration
```

`ref` is the path of a file, or the address of a picture on the web if the provider accepts one (Ollama doesn't). The three braces keep characters such as `&` as they are; chapter 5 explains when you need them. The picture itself is not saved in the state, only its path, its size and a checksum.

## Which model, and how

You may have noticed that no document so far says which model it wants. That is on purpose. Your configuration knows your models, and the same document runs on a laptop today and at a provider tomorrow. Chapter 11 is about this. When one step needs a certain model whatever the run uses, give that step a `model`, and if it is at another provider, a `provider`.

What does belong in a document is how the model should answer:

```yaml
- type: prompt
  name: title
  deterministic: true
  params:
    max_tokens: 40
  template: |
    Write a title for this issue, at most eight words.
    Reply with the title only.

    Issue: {{input.issue}}
```

- `deterministic: true` asks for the likeliest answer instead of a varied one, so that the same question gets the same answer as far as the provider can do that. Some of the newest models can't; then `meta.warnings` says so.
- `max_tokens` limits the length of the answer. An answer that is cut off there is still an answer, and `meta.warnings` tells you about it. It also tells you when the model's context window is full, where a higher `max_tokens` doesn't help: the prompt has to be shorter then, or the model another one.
- `temperature` and `stop` work with every provider that takes them. Any other name under `params` goes to the provider as you wrote it.

## The agent so far

The issue agent, which we'll take from here to a pull request, now begins with facts instead of a word, and has a voice of its own. The whole document is [`examples/02-prompt.yml`](examples/02-prompt.yml): `voice` at the top, then `facts`, then a `reply` that starts with `{{> voice}}`.

```
prime.reply.value
Thank you for reporting this issue. We will look into it this
week.
```

## What goes wrong

**One prompt does three jobs.** "Classify the issue, write a reply, and suggest a fix" gets you a mix of three half-answers, and if one of them is bad you have to ask for all of them again. Make it three steps. Each has a name, a value of its own, and its own chance to be repeated.

**The answer comes with an introduction.** "Sure! Here is your title:" is text too, so nothing fails, and the introduction ends up in your title. Say "Reply with the title only", and say it last or close to it.

**A structured answer without a schema.** `cof check` refuses it:

```yaml
# ✗ json needs a schema
- type: prompt
  name: facts
  prompt_type: json
  template: "Return the kind and the error as JSON: {{input.issue}}"
```

```
Invalid
 - effects[0]: 'schema' is a required property
```

**The step is named after its type.** The name is what every later step has to write, so name the job:

```yaml
# ⚠ call it kind, or title, or whatever it finds out
- type: prompt
  name: prompt
  template: "Is this issue a bug? {{input.issue}}"
```

Names are made of letters, digits and underscores, and don't start with a digit. `value`, `meta`, `input`, `prime` and `runtime` are taken, because they mean something in the state. So is `iter_` with a number, which belongs to loops.

## In short

- `prompt_type` gives an answer a type. `json` needs a `schema`, and an answer that doesn't fit it fails the step.
- The schema is for Circuitry. Tell the model the form as well, in words.
- A type says nothing about whether the answer is true.
- `prompts:` holds text that several steps share, `{{> name}}` puts it in.
- The model belongs in your configuration, the question in the document.
