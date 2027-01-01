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
| `read_files` | whether prompt files and the documents that a `use` names may be read. Without it, a file that isn't there, a cycle of documents and a mistake in a used document are not reported |
| `config_runtime` | the `runtime:` of the config file the document would run with |
| `working_dir` | the folder that a run would start in, a whole path. A `use: {path: ...}` is looked up from the document's own folder first, then from there. Without it, that is the working directory of your program |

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
      "code": "unknown-key",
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
| `json-syntax` | the text isn't JSON |
| `duplicate-key` | a mapping has the same key twice |
| `empty-document` | there is nothing in the file |
| `unsupported-format` | the file isn't YAML, JSON or TOON |
| `unknown-key` | nothing reads this key |
| `renamed-key` | the key has another name now |
| `misplaced-key` | the key is known, but not here |
| `missing-key` | something the step or the document needs isn't there |
| `conflicting-keys` | two keys that exclude each other, or neither of them |
| `wrong-type` | the value is of the wrong kind, such as a list for a text |
| `invalid-value` | the value isn't one of those allowed |
| `invalid-name` | a step can't have this name |
| `duplicate-name` | two steps of the same scope have this name |
| `unknown-type` | there is no such kind of step |
| `invalid-schema` | a prompt's `schema` is no JSON Schema |
| `invalid-params` | a tool's `params` are wrong |
| `unknown-tool` | there is no such tool |
| `template-syntax` | a template is malformed |
| `cel-syntax` | an expression is malformed |
| `unknown-state-path` | a path or a name that is nowhere in the state |
| `bare-input` | a template reads an input without `input.` |
| `prompt-reference` | `{{> name}}` or a declared prompt is wrong |
| `prompt-file` | the file of a prompt can't be used |
| `secret-reference` | a `{secret: ...}` is wrong, or in the wrong place |
| `secret-not-allowed` | this document may not name a secret |
| `unknown-step` | a rule names a step that isn't there |
| `broken-rule` | a run can break a rule of the document |
| `undecided-rule` | nobody can say before a run whether a rule of the document holds |
| `unknown-group` | a concurrency group that isn't configured |
| `invalid-config` | a setting is wrong, or the file it is in isn't used |
| `use-cycle` | documents use each other in a circle |
| `child-document` | a document that a `use` step runs has a problem |
| `ambiguous-path` | a `use` step's path leads to two files: beside the document, and where the run starts |
| `not-allowed` | the configuration doesn't allow a tool or an adapter |
| `not-ready` | something a run needs isn't there on this machine |
| `deprecated` | an old spelling that still works |
| `generic-name` | a step is named after a kind of step |
| `loop-reference` | a path into a loop that doesn't mean what it looks like |
| `sibling-reference` | a step reads another that runs at the same time |
| `whole-step` | a text takes a whole step, not its value |
| `asks-again` | a question in a loop without a name, which begins again after a restart |
| `no-effect` | the setting does nothing here |
| `not-a-string` | YAML reads an argument as something other than text |
| `missing-merge-template` | a prompt that may be split can't be merged |
| `image-not-sent` | the adapter can't send the picture |
| `host-setting` | the document changes, or tries to change, a host setting |
| `other` | every other problem |

The codes are those of `cof check --json`
([Problems as data](../../docs/orchestration-reference.md#problems-as-data)),
which gives the same code, place and fix for the same mistake. Later versions
may have more: treat a code you don't know like `other`.

A `fix` is there only if one edit clearly puts the problem right: the known key
or value for a misspelled one, the new name for an old one, or a missing `state.` or
`input.`. A name that could mean two things, or that is in the text twice, has
none, and neither has a mistake in something that is used through an alias.

A mistake in a document that a `use` runs has the place of the step that leads
there, and its sentence names the file.

The list is what `electricity check` says of the file. `cof check` knows a few
things more: a `name:` with a malformed template, a split prompt without a
template that merges its parts, a picture for an adapter that takes none, an
`allow_tools` with a tool that isn't there, what your configuration allows, and
what a run needs on this machine.

## `unsupported`

Everything in the document that `cof` runs and electricity can't, not only the
first, in the order of the text. `kind` is `tool`, `adapter`, `field` (a key
of the document, such as `plugins`) or `format`. `message` is the
sentence a run is refused with. A value that is only known when a step runs,
such as an adapter that a template names, can't be in this list.
