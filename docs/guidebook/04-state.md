# State

Everything a run gets, does and notices is in one place, the state. At the end of this chapter you can find any value in it, hand a run its input as a file, read a field or a whole list into a prompt, and tell why a prompt had a gap in it.

## A tree with the names you gave

Here is the agent of the last chapter, beside the state of its run:

![The names in the document are the names in the state.](../assets/guidebook/document-and-state.svg)

There is nothing to look up. A step called `reply` in a group called `drafts` leaves its value at `prime.drafts.reply.value`. You know this before the run has begun, and so does every other step. The reference calls this tree the *shadow state*, because it follows the document like a shadow.

It has three parts at the top, and every path begins with one of them:

| Begins with | What is there |
| --- | --- |
| `input` | what you gave the run |
| `prime` | what the steps left, each under its name |
| `runtime` | what Circuitry noted about the run as a whole |

A step can read all three. It can only write to its own place under `prime`. So nothing a step does can change your input, or what another step has said.

`runtime` is mostly for you. `runtime.last_run` has the times and the totals. `runtime.effective_settings` has the adapter, the model and everything else that was in force, and under `sources` who decided it: you on the command line, a file, or nobody.

## Giving a run its input

Each `-e` puts one value under `input`:

```bash
cof run triage.yml --out run.json \
  -e issue="parse_duration fails on 1h30m" \
  -e labels='["parser", "regression"]'
```

If the text after the `=` is JSON, it arrives as what it is. `labels` is a list with two entries, `-e count=3` is a number, and `-e urgent=true` is a yes, not the word "true". Everything else is text.

An issue with ten paragraphs doesn't belong on a command line. Put it into a file:

```json
{
  "issue": "parse_duration fails on 1h30m with ValueError: ...",
  "labels": ["parser", "regression"]
}
```

```bash
cof run triage.yml --state issue.json
```

You can use both. What `-e` says wins over the file.

## Fields and lists

In a template, a path in braces is replaced by what is there. How it comes out depends on what it is. With the input from above, and the facts from chapter 2:

| In the template | In the text |
| --- | --- |
| `{{input.issue}}` | the text, as it is |
| `{{prime.facts.value.kind}}` | `bug`, one field of a record |
| `{{input.labels.0}}` | `parser`, one entry of a list |
| `{{input.labels}}` | `["parser", "regression"]`, all of it as JSON |

A list as JSON is seldom what you want to say to a model. A *section* repeats a piece of the template for each entry. It begins with `{{#path}}` and ends with `{{/path}}`, and `{{.}}` in it is the entry:

```yaml
- type: yield
  name: about
  template: |
    Issue: {{input.issue}}
    {{#input.labels}}
    Somebody gave it the label "{{.}}".
    {{/input.labels}}
```

```
Issue: parse_duration fails on 1h30m
Somebody gave it the label "parser".
Somebody gave it the label "regression".
```

If the entries are records, you can name their fields in the section, `{{name}}` for instance. This way of writing templates is called [Mustache](https://mustache.github.io/mustache.5.html), and what you have seen here is nearly all of it.

## When nothing is there

A path to nothing gives nothing. That is no error, not in `cof check` and not in the run:

```yaml
# ✗ at run time: the input is called issue, not isue
- type: prompt
  name: title
  template: |
    Write a title for this issue, at most eight words.
    Reply with the title only.

    Issue: {{input.isue}}
```

```
Run succeeded

prime.title.value
Please provide the issue you would like me to write a title for.
```

The prompt went out as "Issue: " with nothing after it, and what came back is now the title of your issue. At least you can see that something is wrong. In a longer prompt, a model may fill the gap with something it made up, and then the answer looks fine.

Why isn't it an error? Because gaps are normal. Whether an issue has labels, whether a step was skipped, whether an answer has an optional field: a document has to work with all of these. So Circuitry fills in nothing, and leaves it to you to write templates that still read well then.

Sections do that. When the path is empty or missing, the whole piece is left out. An issue without labels gets no line about labels. A section with `^` is the opposite, and stands only if there is nothing:

```yaml
- type: yield
  name: found
  template: |
    {{#prime.facts.value.error}}
    Error: {{prime.facts.value.error}}
    {{/prime.facts.value.error}}
    {{^prime.facts.value.error}}
    The issue shows no error message.
    {{/prime.facts.value.error}}
```

One kind of gap can be made an error. A document can declare the inputs that it needs, and then a run without one of them stops before the first step. Chapter 10 shows how.

## Asking questions about the state

Templates make text. To decide something, a document needs a yes or a no, and for that there is a second language, *CEL*. You need it from chapter 7 on, but it reads the same state, so here is how. A small tool called `cel` works out an expression and keeps the result:

```yaml
- type: tool
  name: can_search
  provider: cel
  params:
    expr: >-
      state.prime.facts.value.kind == 'bug'
      && state.prime.facts.value.error != ''
```

For our issue, `prime.can_search.value` is `true`.

The paths are the ones you know, with `state.` in front. The rest looks like most programming languages: `==` and `!=`, `<` and `>`, `&&` for and, `||` for or, `!` for not. `'parser' in state.input.labels` asks whether a list has an entry, `size(state.input.labels)` counts, and texts have `contains`, `startsWith` and `endsWith`.

Now the gaps. A template can leave out what isn't there. A question can't: is `x` equal to `'bug'` when there is no `x`? CEL has no answer, and a condition without an answer counts as no. **It doesn't matter which way round you ask.** Say that there is no step `related`, or that it was skipped and its value is empty:

| The question | A condition takes it as |
| --- | --- |
| `state.prime.related.value != ''` | no |
| `state.prime.related.value == ''` | no |
| `!(state.prime.related.value == '')` | no |

The run goes on, with a warning on the terminal that names the path. The `cel` tool, which isn't a condition but keeps a value, keeps an empty one.

One question is about the gap itself, and so it has an answer. `null` is CEL's word for nothing, and a value that is empty and a path that isn't there are both `null`:

| The question | A condition takes it as |
| --- | --- |
| `state.prime.related.value == null` | yes |
| `state.prime.related.value != null` | no |

These two give no warning.

Only a gap that decides the result makes a question a no:

```
state.input.urgent || state.prime.related.value != ''
```

An urgent issue is a yes here, whether `related` is there or not. And `has(...)` asks if a path is there at all, and always has an answer. (It is a yes for a value that is there and empty, such as that of a skipped step.) Here it looks before the second half counts:

```yaml
- type: tool
  name: labelled
  provider: cel
  params:
    expr: "has(state.input.labels) && size(state.input.labels) > 0"
```

So ask for what you need, not for what is missing. `size(...) > 0` is a no if there is nothing, and that is the right answer. In chapter 7 you can also tell a condition that a gap is an error.

## Looking into a run

When a run did something strange, its state tells you why, and there are three places to look first. The program `jq`, which most systems have or can install, picks them out of the file that `--out` wrote:

```bash
jq .prime.facts.value run.json
jq -r .prime.facts.meta.prompt_sent run.json
jq .runtime.last_run.totals run.json
```

The first shows what the step left. The second shows what the model really read, and a gap is easy to see there:

```
Read this issue. Return ONLY a JSON object with two fields:
...
Issue: Durations of more than a day.
Somebody gave it the label "question".
```

The third shows what it cost.

The state keeps every prompt in full. If you send whole files to a model, that can make a large file, or one that you don't want to keep. `prompt_sent: sha256` leaves out the text and keeps its length and a checksum, and `prompt_sent: "head:500"` keeps the beginning:

```yaml
runtime:
  state:
    prompt_sent: "head:500"
```

This goes at the top of the document or into your configuration. The model still gets everything.

## The agent so far

The agent now reads the labels that somebody has put on the issue, and mentions an error only if there is one. In `facts`, the template ends like this:

```
Issue: {{input.issue}}
{{#input.labels}}
Somebody gave it the label "{{.}}".
{{/input.labels}}
```

It makes a difference. For the issue "Durations of more than a day.", which could mean anything, the model said `feature`. With the label `question` it said `question`. The whole document is [`examples/04-state.yml`](examples/04-state.yml).

## What goes wrong

**The path doesn't begin at the top.** The issue is at `{{input.issue}}`, not at `{{issue}}`. The kind is at `{{prime.facts.value.kind}}`, not at `{{facts.value.kind}}`. Begin with `input`, `prime` or `runtime`, always. You will see shorter forms that work in some places. They stop working when you move the step. The whole path works everywhere, also in the middle of a group.

**The two languages get mixed up.** `state.` belongs in expressions and not in templates:

```yaml
# ⚠ a template knows no state.
- type: prompt
  name: title
  template: "Write a title for this issue: {{state.input.issue}}"
```

In a template this is one more path to nothing, and `cof check` warns you. The other way round, it is an error:

```yaml
# ✗ an expression needs state. in front
- type: tool
  name: is_bug
  provider: cel
  params:
    expr: "prime.facts.value.kind == 'bug'"
```

```
CEL expression at 'prime.effects[0]': 'prime' is a state
namespace: in CEL, write 'state.prime'.
```

**`.value` is missing.** `{{prime.facts}}` is the whole entry, with everything in `meta`, as a page of JSON. The model will read it, and may even find the answer in it. `cof check` warns you, and says what to write.

**A group is read like a step.** `{{prime.drafts.value}}` is `true`. The texts are one level further in.

## In short

- `input` is what you gave, `prime` what the steps left, `runtime` what Circuitry noted.
- The path of a value is the names above it, from the top.
- `{{#path}}` ... `{{/path}}` repeats for each entry of a list, and disappears if there is nothing.
- In a template, a gap is empty. In a condition, a gap that decides is a no.
- `meta.prompt_sent` shows what the model really read.
