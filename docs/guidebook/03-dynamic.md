# Dynamic

The steps of a document run one after the other. At the end of this chapter you can run some of them side by side, group them under a name, and put what they found together into one text.

## Side by side

An issue needs a title, a reply, and somebody who thinks about what is still unclear. These are three prompts, and none of them needs the answer of another. So they don't have to wait for each other:

```yaml
effects:
  - type: dynamic
    name: drafts
    flow: tree
    effects:
      - type: prompt
        name: title
        template: |
          Write a title for this issue, at most eight words.
          Reply with the title only.

          Issue: {{input.issue}}

      - type: prompt
        name: reply
        template: |
          Reply as the maintainer to whoever filed this issue.
          Thank them, and say that somebody will look at it this
          week. Promise nothing else. Two plain sentences.

          Issue: {{input.issue}}

      - type: prompt
        name: questions
        template: |
          Somebody has to repair what this issue is about.
          Write the two questions that they would ask first.
          One line each, nothing else.

          Issue: {{input.issue}}
```

A `dynamic` is a group of steps with a name. It asks no model and does nothing itself. It only says how the steps in it run, and `flow: tree` means all at once.

In the state, the group is one more level. Its steps are inside it:

```yaml
prime:
  drafts:
    value: true
    title:
      value: parse_duration Fails for 1h30m, Works for 90m
    reply:
      value: Thank you for reporting this issue. ...
    questions:
      value: What is the exact input string being ...
```

So the title is now at `prime.drafts.title.value`, with the name of the group in its path. The group's own value is `true` when everything in it has run. There is nothing else in it, and there is no need to read it.

## Chain and tree

A group has one of two flows. In a `chain`, each step waits for the one before it, and can read what that one left. This is what you get when you write no `flow`. In a `tree`, all steps start together, and the group is done when the slowest one is.

We gave a laptop three prompts of different lengths, first as a chain and then as a tree:

![Three prompts as a chain and as a tree. The chain takes as long as all three together, the tree as long as the longest one.](../assets/guidebook/chain-and-tree.svg)

The tree was faster, but not three times as fast. Each prompt took longer than it did alone, because all three shared one graphics card. A provider has more than one, so there a tree of prompts takes about as long as its longest one.

A tree starts everything it has. With thirty steps that may be more than your computer or your provider's limits allow. `max_concurrency: 4` beside `flow: tree` keeps it to four at a time.

## What a branch can see

All steps of a tree start from the same state: the one from before the tree. What the others are doing meanwhile, they can't see. Here `reply` wants to use the title, and there isn't one yet:

```yaml
# ✗ at run time: title and reply start together
- type: dynamic
  name: drafts
  flow: tree
  effects:
    - type: prompt
      name: title
      template: |
        Write a title for this issue, at most eight words.
        Reply with the title only.

        Issue: {{input.issue}}

    - type: prompt
      name: reply
      template: |
        Write a reply to the issue with this title:
        {{prime.drafts.title.value}}
```

The run succeeds. The place of the title stays empty, and the model answers the question it got:

```
Of course! Please provide the title of the issue you'd like me
to reply to.
```

If one step needs another one's answer, they belong in a chain. That is the only question to ask when you choose a flow: does this step read what that one writes?

## Groups in groups

A step of a tree can be a group again. This tree has two branches. One is a single prompt, the other is a chain of two, where the second improves what the first has written:

```yaml
- type: dynamic
  name: drafts
  flow: tree
  effects:
    - type: prompt
      name: title
      template: |
        Write a title for this issue, at most eight words.
        Reply with the title only.

        Issue: {{input.issue}}

    - type: dynamic
      name: answer
      flow: chain
      effects:
        - type: prompt
          name: draft
          template: |
            Reply as the maintainer to whoever filed this issue.

            Issue: {{input.issue}}

        - type: prompt
          name: short
          template: |
            This is a draft of a reply to a bug report:

            {{prime.drafts.answer.draft.value}}

            Write it again in two sentences, without any promise.
            Answer with the new text only.
```

`flow: chain` could be left out. It is there for the reader.

The draft promised to fix the bug "as soon as possible". The second prompt made this of it:

```
prime.drafts.answer.short.value
Thank you for reporting this issue. We are currently
investigating the problem and will provide updates as soon as
we have more information.
```

Better, but "will provide updates" is a promise too. A model that corrects a text makes mistakes of its own, and in chapter 8 we'll let it go round more than once.

Look at the path in the last template: `prime`, then every group from the outside to the inside, then the step, then `value`. It is the same path from everywhere in the document, also from inside the group. If you are ever unsure what a path is, read the names above the step, from the left margin inwards.

The document itself is a group, too, and it is a chain unless you say otherwise. If all its steps can run at once, write `flow: tree` at the top, beside `effects`.

## Putting it together

After the tree we have a title in one place, a reply in another, and the facts in a third. A person wants to see one text. No model is needed for that, only a template:

```yaml
- type: yield
  name: summary
  template: |
    {{prime.drafts.title.value}}
    Kind: {{prime.facts.value.kind}}
    Error: {{prime.facts.value.error}}

    {{prime.drafts.reply.value}}
```

A `yield` fills in its template, and the text is its value. It costs no tokens and takes no time, and what it says is exactly what you wrote. If you catch yourself asking a model to "combine the following texts without changing them", use a `yield`.

It is also a good last step, because `cof run` prints the value of the last step.

Later steps can read the text at `prime.summary.value`, like any other value. In a prompt you can also write `{{> summary}}`, as with the shared texts of chapter 2. That works for a `yield` and for a prompt whose answer is text.

## The agent so far

The agent now finds the facts, then writes a title and a reply side by side, and puts everything on one page. The whole document is [`examples/03-dynamic.yml`](examples/03-dynamic.yml). In short form, it is this:

```
facts           a prompt with a schema
drafts          a tree
  title         a prompt
  reply         a prompt
summary         a yield
```

```bash
cof run triage.yml \
  -e issue="parse_duration fails on 1h30m with ValueError: \
invalid duration. 90m works."
```

```
Run succeeded

prime.summary.value
parse_duration Fails for 1h30m
Kind: bug
Error: invalid duration

Thank you for reporting this issue. We will look into it this
week.

Totals: 2.2s  ·  5 effects  ·  ↑247 ↓39 tok
```

Five steps: the group counts as one.

`reply` reads the kind from `facts`, and that is fine. `facts` is not in the tree. It was finished before the tree began.

## What goes wrong

**A branch reads its neighbor.** You have seen it: the run succeeds, and a gap is in the prompt. `meta.prompt_sent` shows the gap. `cof check` warns you before that:

```
effects[0].effects[1]: 'prime.drafts.title' has no value here
— it is in another branch of the 'flow: tree' dynamic 'drafts'
('effects[0]'), and the branches run at the same time and don't
see each other. Read it in a step after the tree, or use
'flow: chain'.
```

**The name of the group is missing.** `{{prime.title.value}}` for a title inside `drafts` is a path to nothing, and gives you nothing, without an error. `cof check` warns about this one, too, and tells you the whole path.

**A tree for things that belong in order.** Two steps that write the same file, or one that needs what the other has installed, read nothing from each other's state and still depend on each other. Use a chain.

**A group with exactly three steps because three sounds right.** Count what the task needs. If the number is only known when the run has begun, such as one step for each failing test, you want a loop (chapter 8).

## In short

- A `dynamic` is a group of steps with a name, and the name is part of every path into it.
- `flow: chain` is one after the other, and each step sees the ones before it. `flow: tree` is all at once, and no step sees another.
- Put two steps into a tree if neither reads what the other writes.
- `yield` fills in a template without asking a model.
