# Complexity

In chapter 11 you wrote down which model each step gets. Circuitry can also decide that by itself. At the end of this chapter you can have every prompt measured before it is sent, and let the measure choose the model. You can see why a step got the model it got, and you know what the measure doesn't see.

## Easy prompts, hard prompts

The agent sends seven prompts for our bug. Some are one line and a short answer, and others hold a whole file. Put this into your configuration, with your own two models:

```json
{
  "default_adapter": "ollama",
  "runtime": {
    "complexity": {
      "scoring": {"enabled": true},
      "routing": {
        "enabled": true,
        "bands": [
          {"name": "light", "max": 21, "model": "molmo3:8b"},
          {"name": "heavy", "model": "qwen4"}
        ]
      }
    }
  }
}
```

`scoring` gives each prompt a *score* from 0 to 100, just before it is sent. `routing` uses it: a prompt with a score of 21 or less goes to the small model, every other one to the large one. Each line of the table is a *band*.

Now run the agent as before, without a profile and without `--model`, and have it say what it does:

```bash
cof run triage.yml --explain-routing --out run.json \
  -e repo=durations \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

For each prompt there is a line, a moment before it is sent:

```
▸ prime.facts score 20.0/100 · band light · model molmo3:8b
  · why router
```

These are all of them:

| Step | Score | Model |
| --- | --- | --- |
| `facts` | 20.0 | small |
| `title` | 9.0 | small |
| `reply` | 12.1 | small |
| `reason`, twice | 18.8 | small |
| `plan` | 22.7 | large |
| `code` | 25.6 | large |

This is the choice that we would have made ourselves. The plan and the code are the two things that the small model can't do, and they are what the large one got. The repair was right, and the tests passed.

In chapter 11, the reasons came from the large model as well. A profile can't reach into a document that is called. The bands can: they are for the whole run.

## What is measured

No model is asked how hard a prompt is. Circuitry looks at seven things that can be counted, so a score costs nothing, and the same prompt always gets the same one:

| Name | What counts |
| --- | --- |
| `prompt_size` | how long the text is, after it has been filled in |
| `state_references` | how many different values it reads |
| `prompt_type` | the form of the answer: `boolean` and `number` are low, text is in the middle, JSON is high |
| `output_schema` | how many fields the schema has, and how deep it goes |
| `output_size` | how long the answer may be, if the schema says so |
| `structural_position` | how deep the step is in groups, loops and conditions |
| `keywords` | words like "compare", "plan" or "prove" |

You find the score in the state, with everything that went into it:

```bash
jq .prime.facts.meta.complexity run.json
```

For `facts`, that is 7.1 for the two values that it reads, 6.4 for the JSON, 5.1 for the schema and 1.3 for the length. Together they are 20. The score is there also when the prompt fails.

If one of the seven matters more to you than the others, give it more `weight`. And with `keywords`, you can name your own words, with a number from 0 to 1 for each. Your list takes the place of the built-in one:

```json
{
  "runtime": {
    "complexity": {
      "scoring": {
        "enabled": true,
        "weights": {"prompt_size": 2.0},
        "keywords": {"plan": 0.3, "repair": 0.5}
      }
    }
  }
}
```

The [page about routing](../routing.md) has the built-in weights and words.

## The form, not the task

Here are two prompts. Which one is harder?

```yaml
effects:
  - type: prompt
    name: riddle
    template: |
      Is there a largest pair of prime numbers that are two
      apart? Settle the question.

  - type: prompt
    name: form
    prompt_type: json
    schema:
      type: object
      properties:
        kind: {type: string, enum: [bug, feature, question]}
        error: {type: string}
        version: {type: string}
        labels:
          type: array
          items: {type: string}
          maxItems: 5
    template: |
      Fill in this form from the issue. Return ONLY JSON.

      Issue: {{input.issue}}
```

The first has been open for more than a hundred years. It gets a score of 3.0, and the form gets 18.1.

So the score doesn't know what a prompt is about. It knows how much there is in it: how many parts, how much text, how strict the answer. In most documents these go together, because the hard steps are the ones that read everything the others have found. When they don't, say so yourself. That is what the next section but one is for.

## Where to draw the line

Nobody can tell you that 21 is the right number. It was right for our agent and our two models. This is how to find yours.

`cof score` shows the scores of a document without running it:

```bash
cof score agent/bug.yml
```

It lists every step, and gives a reason where there is no score. A tool has no prompt, and a document that is called isn't opened yet, so ask about that one separately. The two prompts in `bug.yml` have these scores:

```
reasons.reason   14.6   light
plan             22.3   heavy
```

These are estimates, made from the templates before anything is filled in. In the run, the reasons had 18.8, because by then the code and the test results were in the prompt. So take the numbers of a real run for the decision. Run the agent with the large model for everything, look at the scores, and try the small one from the bottom up. The line goes under the first step that it gets wrong.

A few rules about the bands:

- `max` belongs to its band. With `"max": 21`, a score of 21 is still `light`.
- The last band has no `max`. It takes everything that is left, and it has to be there.
- There can be as many as you like, from the lowest `max` to the highest.
- `model` is a name that your adapter knows. All bands use the adapter of the run.

**A long input moves the line.** We gave the agent the same issue with sixty lines of a log file below it. `facts` now had a score of 28.2, and went to the large model. That is what you want, since there was more to read this time. A profile couldn't have known.

## Who has the last word

The bands are for the steps that nobody has said anything about. In the order of chapter 11, the choice by score stands right under the profile's model for the run, and above the document's. So:

- A step that names its own `model` keeps it.
- `--model` beats the bands, for all steps that name none.
- A model in a profile, for one step or for the run, beats them, too.
- The `model` at the top of a document and your `default_model` don't. The bands take their place.

A profile can also talk about the bands instead of naming a model. This is a file `profiles/careful.yml`:

```yaml
effects:
  drafts.reply:
    routing: heavy
  drafts.title:
    routing: false
```

The reply goes to the model of the band `heavy`, whatever its score is. The title stays out of it, and gets the model that it would get without any bands.

The state says who decided. `meta.model_reason` is `router` if it was the score, `explicit` if somebody has named the model for this step, `profile` if a profile has named it for the `use` that called the document, and `default` otherwise. `meta.complexity.band` is the band that would fit the score. It is there even if somebody else had the last word, so you can see what you have overruled.

If you want the bands to win against everything, set `respect_explicit: false` beside them. That is good for an experiment, to see what a run would cost with small models only. It is a nuisance in a configuration that you share, because then nobody's `model` counts any more.

## Four switches

Measuring and choosing are two of four things that Circuitry can do with a prompt before it is sent. All of them are off until you switch them on:

| Switch | What it does | Needs |
| --- | --- | --- |
| `scoring` | measures every prompt | nothing |
| `routing` | chooses the model by the score | `scoring` |
| `decomposition` | has a prompt with a high score taken apart by a model | `scoring` |
| `splitting` | cuts up an input that is too long | nothing |

The next chapter is about the last two.

They all stand under `runtime.complexity` in your configuration, and each has a switch for one run: `--scoring`, `--routing`, `--decompose` and `--split`, or with a `no-` in front, `--no-routing` for instance. That switches the thing on or off, and leaves its settings as they are.

The document that you run can bring its own `runtime.complexity`, even if it is from a library. It takes the place of yours as a whole, and isn't mixed with it. A document that says only this has no bands, whatever is in your configuration:

```yaml
runtime:
  complexity:
    scoring:
      enabled: true

effects:
  - type: prompt
    name: title
    template: |
      Write a title for this issue, at most eight words.

      Issue: {{input.issue}}
```

It is rarely a good idea. The names of the models are a matter of your computer, and so are the bands.

## A rule that asks for the score

The score is a value in the state, so a condition can read it. Here a plan gets a second look only if the prompt for it was a large one:

```yaml
- type: if
  if:
    mode: cel
    expr: "state.prime.plan.meta.complexity.score > 25.0"
  then:
    - type: prompt
      name: check
      template: |
        Which step of this plan is most likely to be wrong?
        One sentence.

        {{prime.plan.value}}
```

With `scoring` off, there is no score, and the gap is a no (chapter 4).

## The agent so far

The agent's documents haven't changed, and it doesn't need a profile for its models any more. We ran it twice with the bands and twice with the large model for everything. The repair was right all four times. With the bands it took 46 and 55 seconds, without them 57 both times.

That is not much. The plan and the code take most of the time, and they go to the large model in both cases. On your own computer, the bands are a convenience. With a provider they are money: five of the seven prompts go to the model that costs less, and with a hundred issues, you'd notice.

Should you use a profile or the bands? If your document has a few steps and you know them, write a profile. It says what you mean, and nothing moves. The bands are for many steps, for documents that call others, and for inputs that are sometimes short and sometimes long.

## What goes wrong

**The run doesn't start.** The last band has a `max`, `routing` is on without `scoring`, or a weight has a misspelled name. The message says which it is:

```
Error: runtime.complexity.routing.bands must end with a
catch-all band — an entry with no 'max' — so every score
resolves to a model.
```

`cof check` doesn't look at this part of the configuration, and says "Valid". `cof score` does look.

**A hard step gets the small model.** It is short and reads little, like the riddle. Name a model for it, or give it `routing: heavy` in a profile. A lower line for all steps is the wrong cure.

**Everything goes to the large model.** Then the line is too low for the length of your inputs. Look at the scores of a real run, not at those of `cof score`.

**The band says one thing and the model is another.** `band heavy · model molmo3:8b · why explicit` is no contradiction. The score would have chosen the large model, but somebody has named the small one.

**A step has its own provider.** The band chooses only the model. A step with `provider: openai` asks OpenAI for `molmo3:8b`, and fails. Name both, as in chapter 11: with `provider: "openai:gpt-6-luna"`, the step uses that model whatever the band is. `meta.model` has its name then, but `meta.model_reason` says `router` or `default`, and not `explicit`.

**A new model, and the old line.** The line depends on what your small model can do. When you change the model, look for the line again.

## In short

- `scoring` measures each prompt before it is sent, by counting and without a model.
- `routing` turns the score into a model, with a table of bands. The last one has no `max`.
- The score sees how much is in a prompt, not how hard the question is.
- Whoever names a model beats the bands. `meta.model_reason` says who it was.
- Find the line with the scores of a real run: `--explain-routing`.
