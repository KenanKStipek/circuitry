# `inspect`: what a program that shows a document needs

`electricity_compiler::inspect(text, options)` takes the text of an
orchestration and says what is in it and where: its steps as a tree, the
inputs it declares and reads, what a check says about it, and what
electricity can't run in it. It is for an editor, a drawing or a linter. It
runs nothing, and it reads nothing from the disk unless you allow it.

```rust
use electricity_compiler::{InspectOptions, inspect};

let options = InspectOptions {
    path: Some("triage.yml".into()),
    ..InspectOptions::default()
};
let found = inspect(&text, &options);
let json = serde_json::to_string(&found)?;
```

| Option | Meaning |
|---|---|
| `format` | `Yaml` (the default), `Json` or `Toon`; `Format::of(path)` tells from a file's name |
| `path` | the file the text is, or will be, saved as; some sentences name it |
| `read_files` | whether prompt files and the documents of `use: path:` may be read. Without it, a file that isn't there and a cycle of documents are not reported |
| `config_runtime` | the `runtime:` of the config file the document would run with |

A text of 1,000 lines takes less than 10 ms in an optimized build, after the
first call in a process, which prepares the schema and takes about 15 ms
longer.

## An example

```yaml
name: Triage
effects:
  - type: loop
    max_iterations: 3
    while: {mode: cel, expr: state.prime.look.value != 'done'}
    body:
      - type: tool
        name: look
        provider: web_fetch
        params: {url: "{{input.ticket}}"}
        colour: red
```

```json
{
  "outline": {
    "name": {
      "text": "Triage",
      "span": {"start": {"line": 0, "column": 6, "offset": 6}, "end": {"line": 0, "column": 12, "offset": 12}}
    },
    "fields": [
      {
        "name": "name",
        "key": {"start": {"line": 0, "column": 0, "offset": 0}, "end": {"line": 0, "column": 4, "offset": 4}},
        "value": {"start": {"line": 0, "column": 6, "offset": 6}, "end": {"line": 0, "column": 12, "offset": 12}},
        "alias": false
      },
      {
        "name": "effects",
        "key": {"start": {"line": 1, "column": 0, "offset": 13}, "end": {"line": 1, "column": 7, "offset": 20}},
        "value": {"start": {"line": 2, "column": 2, "offset": 24}, "end": {"line": 10, "column": 19, "offset": 259}},
        "alias": false
      }
    ],
    "steps": [
      {
        "kind": "loop",
        "name": null,
        "branch": "effects",
        "document_path": "effects[0]",
        "state_path": null,
        "span": {"start": {"line": 2, "column": 4, "offset": 26}, "end": {"line": 10, "column": 19, "offset": 259}},
        "alias": false,
        "fields": [
          {
            "name": "type",
            "key": {"start": {"line": 2, "column": 4, "offset": 26}, "end": {"line": 2, "column": 8, "offset": 30}},
            "value": {"start": {"line": 2, "column": 10, "offset": 32}, "end": {"line": 2, "column": 14, "offset": 36}},
            "alias": false
          },
          {
            "name": "max_iterations",
            "key": {"start": {"line": 3, "column": 4, "offset": 41}, "end": {"line": 3, "column": 18, "offset": 55}},
            "value": {"start": {"line": 3, "column": 20, "offset": 57}, "end": {"line": 3, "column": 21, "offset": 58}},
            "alias": false
          },
          {
            "name": "while",
            "key": {"start": {"line": 4, "column": 4, "offset": 63}, "end": {"line": 4, "column": 9, "offset": 68}},
            "value": {"start": {"line": 4, "column": 11, "offset": 70}, "end": {"line": 4, "column": 62, "offset": 121}},
            "alias": false
          },
          {
            "name": "body",
            "key": {"start": {"line": 5, "column": 4, "offset": 126}, "end": {"line": 5, "column": 8, "offset": 130}},
            "value": {"start": {"line": 6, "column": 6, "offset": 138}, "end": {"line": 10, "column": 19, "offset": 259}},
            "alias": false
          }
        ],
        "condition": {
          "field": "while",
          "mode": "cel",
          "text": {
            "text": "state.prime.look.value != 'done'",
            "span": {"start": {"line": 4, "column": 29, "offset": 88}, "end": {"line": 4, "column": 61, "offset": 120}}
          },
          "span": {"start": {"line": 4, "column": 11, "offset": 70}, "end": {"line": 4, "column": 62, "offset": 121}}
        },
        "limits": [
          {
            "name": "max_iterations",
            "value": 3,
            "span": {"start": {"line": 3, "column": 20, "offset": 57}, "end": {"line": 3, "column": 21, "offset": 58}}
          }
        ],
        "reads": [
          {
            "path": "prime.look.value",
            "step": "effects[0].body[0]",
            "document_path": "effects[0].while.expr",
            "span": {"start": {"line": 4, "column": 29, "offset": 88}, "end": {"line": 4, "column": 51, "offset": 110}}
          }
        ],
        "uses": null,
        "steps": [
          {
            "kind": "tool",
            "name": {
              "text": "look",
              "span": {"start": {"line": 7, "column": 14, "offset": 165}, "end": {"line": 7, "column": 18, "offset": 169}}
            },
            "branch": "body",
            "document_path": "effects[0].body[0]",
            "state_path": "prime.look",
            "span": {"start": {"line": 6, "column": 8, "offset": 140}, "end": {"line": 10, "column": 19, "offset": 259}},
            "alias": false,
            "fields": [
              {
                "name": "type",
                "key": {"start": {"line": 6, "column": 8, "offset": 140}, "end": {"line": 6, "column": 12, "offset": 144}},
                "value": {"start": {"line": 6, "column": 14, "offset": 146}, "end": {"line": 6, "column": 18, "offset": 150}},
                "alias": false
              },
              {
                "name": "name",
                "key": {"start": {"line": 7, "column": 8, "offset": 159}, "end": {"line": 7, "column": 12, "offset": 163}},
                "value": {"start": {"line": 7, "column": 14, "offset": 165}, "end": {"line": 7, "column": 18, "offset": 169}},
                "alias": false
              },
              {
                "name": "provider",
                "key": {"start": {"line": 8, "column": 8, "offset": 178}, "end": {"line": 8, "column": 16, "offset": 186}},
                "value": {"start": {"line": 8, "column": 18, "offset": 188}, "end": {"line": 8, "column": 27, "offset": 197}},
                "alias": false
              },
              {
                "name": "params",
                "key": {"start": {"line": 9, "column": 8, "offset": 206}, "end": {"line": 9, "column": 14, "offset": 212}},
                "value": {"start": {"line": 9, "column": 16, "offset": 214}, "end": {"line": 9, "column": 41, "offset": 239}},
                "alias": false
              },
              {
                "name": "colour",
                "key": {"start": {"line": 10, "column": 8, "offset": 248}, "end": {"line": 10, "column": 14, "offset": 254}},
                "value": {"start": {"line": 10, "column": 16, "offset": 256}, "end": {"line": 10, "column": 19, "offset": 259}},
                "alias": false
              }
            ],
            "condition": null,
            "limits": [],
            "reads": [
              {
                "path": "input.ticket",
                "step": null,
                "document_path": "effects[0].body[0].params.url",
                "span": {"start": {"line": 9, "column": 25, "offset": 223}, "end": {"line": 9, "column": 37, "offset": 235}}
              }
            ],
            "uses": null,
            "steps": []
          }
        ]
      }
    ],
    "reads": [],
    "read_to": null
  },
  "inputs": [
    {
      "name": "ticket",
      "declared": false,
      "type": null,
      "required": false,
      "default": null,
      "has_default": false,
      "description": null,
      "document_path": "effects[0].body[0].params.url",
      "span": {"start": {"line": 9, "column": 25, "offset": 223}, "end": {"line": 9, "column": 37, "offset": 235}}
    }
  ],
  "problems": [
    {
      "code": "other",
      "severity": "warning",
      "message": "effects[0].body[0]: unknown key 'colour' on a 'tool' effect is ignored. Known keys: description, expect, group, label, model, name, on_error, params, params_json, prompt, provider, retries, timeout_ms, type.",
      "document_path": "effects[0].body[0].colour",
      "span": {"start": {"line": 10, "column": 8, "offset": 248}, "end": {"line": 10, "column": 14, "offset": 254}},
      "fix": null
    }
  ],
  "unsupported": [
    {
      "kind": "tool",
      "name": "web_fetch",
      "message": "electricity <version> is a preview and can't run this orchestration: prime.look is a tool effect with provider \"web_fetch\"; use `cof run` instead",
      "document_path": "effects[0].body[0].provider",
      "span": {"start": {"line": 8, "column": 18, "offset": 188}, "end": {"line": 8, "column": 27, "offset": 197}}
    }
  ]
}
```

## Places

A `span` goes from `start` up to, not including, `end`. `line` and `column`
count from 0, `column` in characters (Unicode code points). `offset` is in
bytes of the text as you gave it, with its Windows line endings if it has
them.

A step that is used from elsewhere in the document (`- *alias`), and a field
that comes from elsewhere (`<<: *alias`), has `"alias": true`, and its places
are the place where it is used.

A `document_path` is written the way `cof check` writes one:
`effects[1].then[0]`, `finally[0].params.url`, `interface.inputs['my input']`.

## `outline`

`steps` is the tree of the steps. `kind` is a step's `type`, with `if` for its
old name `conditional`. `branch` is the list it is in: `effects`, `finally`,
`then`, `else` or `body`.

`state_path` is where its result is in the state. Inside a loop with a name
the pass is left open: `prime.poll.iter_<N>.look`. A step without a name has
no result of its own, and `null` here.

`reads` has every path of the state that the step's templates (`{{...}}`),
expressions and `{from: ...}` read, as it is written; in an expression,
without `state.`. `step` is the `document_path` of the step it means there,
by the same rules as in a run: the current pass of a loop first, then the
steps around it. A loop's own value (`item`, `iter`) means the loop. It is
`null` for an input, and for a path no step of the document writes. A bare
name is listed only if it means a step or a loop's value.

`limits` has `max_iterations`, `max_effects`, `max_steps`, `max_concurrency`
and `timeout_ms` where they are whole numbers.

A text that doesn't parse has an outline as far as it can be read. `read_to`
is where that ends; for a text that parses, it is `null`. The one
exception is a JSON text with more than 255 lists and objects inside each
other, which is read as far as the 255th.

## `inputs`

First the inputs that the document declares under `interface.inputs`, then
those it reads without declaring them (`"declared": false`), each at the place
where it is first read.

## `problems`

What a check says, in the same words: its errors, then its warnings. A
document with a syntax error has that one problem.

| Field | |
|---|---|
| `code` | what kind of problem it is, one of the codes below |
| `severity` | `error` or `warning` |
| `message` | the sentence |
| `document_path` | where in the document; empty for the document itself, or if the place isn't known |
| `span` | the same in the text: the key, or the whole step; `null` if the place isn't known |
| `fix` | the one edit that puts it right: `text` in place of what `span` covers; `null` if there is no single one |

| Code | |
|---|---|
| `yaml-syntax` | the text isn't YAML |
| `other` | every other problem |

This is a first version of the list. The fields stay as they are. More
problems get a code of their own, a place and a fix in later versions: treat a
code you don't know like `other`. Today `fix` is always `null`.

The list is what `electricity check` says of the file. `cof check` knows a few
things more: a mistake in a document that a `use: path:` runs, a `name:` with a
malformed template, a split prompt without a template that merges its parts, and
a picture for an adapter that takes none.

## `unsupported`

Everything in the document that `cof` runs and electricity can't, not only the
first, in the order of the text. `kind` is `tool`, `adapter`, `field` (a key
of the document, such as `ref` or `plugins`) or `format`. `message` is the
sentence a run is refused with. A value that is only known when a step runs,
such as an adapter that a template names, can't be in this list.
