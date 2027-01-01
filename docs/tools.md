# Tools

<!-- Written by scripts/generate-tool-params.py from the tools' own tables. Change those, not this page. -->

Every tool that comes with Circuitry, with what a step can give it. `cof info tool:<name>` prints one of them on your screen, for the version that you have.

A `tool` step names its tool as `provider`, and what it gives the tool stands under `params`:

```yaml
- type: tool
  name: notes
  provider: fs
  params:
    mode: read
    path: notes.txt
```

The result is then at `prime.notes.value`. [The reference](orchestration-reference.md#tool) has what every `tool` step can have, whichever tool it names.

How to read the tables:

- Some tools can do several things. The parameter `mode` chooses one of them. The column "Mode" says where a parameter counts; elsewhere the tool doesn't look at it.
- "Without it" is what you get when you leave the parameter out: **an error**, or the value that the tool then takes.
- A number, and `true` or `false`, can also be a text, as a template gives it: `limit: "{{input.limit}}"`. A few parameters of `cel` and `ask` can't be a text: their row says so, and a text there is an error.
- A template always gives a text. To pass a list or a mapping from another step, write `{from: <path>}`, such as `ids: {from: prime.names.value}`: [Params by reference](orchestration-reference.md#params-by-reference).
- `cof check` compares every step with these tables, and a run does it before its first step: [what it says, and when](orchestration-reference.md#tool-params-checked).
- Some tools need a library that doesn't come with Circuitry: the text above the table names it. `cof doctor` says which tools are ready on your computer.

## How to add a library

A library has to be in the same environment as `cof`. Wherever `cof` tells you that one is missing, it also has the command for your computer: copy it, and run your document again. `cof info tool:<name>` has the command, too.

By hand, it depends on how `cof` was installed. With `duckdb`, for example:

| How `cof` was installed | How to add `duckdb` |
| --- | --- |
| With [our installer](../README.md#install-and-run), or with pipx | `pipx inject circuitry-cof duckdb` |
| In an environment of your own, or from a checkout | `/path/to/that/python -m pip install duckdb` |
| As a tool of uv | `uv tool install <what you installed cof from> --with duckdb` |

- `pip install duckdb` alone puts the library somewhere else, where `cof` doesn't see it.
- A name with brackets goes into quotes: `"psycopg[binary]"`.
- You can name several libraries at once. This adds what most of the small tools need:

  ```sh
  pipx inject circuitry-cof dnspython python-whois pdfplumber lxml beautifulsoup4 psutil wikipedia-api feedparser requests trafilatura RestrictedPython
  ```

- uv takes out everything that its command doesn't name, so name what you have added before as well, each with a `--with`. The command that `cof` shows does that. If it shows you two, run the first, and then ask `cof` again.
- The tools `playwright` and `screenshot` also need a browser. The same Python gets it, once: `/path/to/that/python -m playwright install chromium`. `cof info tool:playwright` has the whole command.

## Values and text

[`awk`](#awk), [`base64`](#base64), [`cel`](#cel), [`clock`](#clock), [`diff_patch`](#diff_patch), [`hash`](#hash), [`hex`](#hex), [`json`](#json), [`math`](#math), [`regex`](#regex), [`sed`](#sed), [`uuid`](#uuid), [`validate_yaml`](#validate_yaml)

### awk

Runs an `awk` program over text.

It runs `awk`, `gawk` or `mawk`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | The `awk` program, then the files to read. Without a file it reads `stdin`. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: second_words
  provider: awk
  params:
    args: ["{print $2}"]
    stdin: "one two three"
```

### base64

Encodes and decodes Base64.

Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `encode` | Turns text into Base64. |
| `decode` | Turns Base64 back into text. |

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `mode` | text | `encode` | What to do. One of `encode` or `decode`. |
| `input` | text | **an error** | The text to encode, or the Base64 to decode. |
| `encoding` | text | `utf-8` | The character encoding of the plain text. |
| `urlsafe` | true or false | `false` | Uses `-` and `_` in place of `+` and `/`, and no `=` at the end, so that the result can stand in a web address. |

```yaml
- type: tool
  name: encoded
  provider: base64
  params:
    mode: encode
    input: "Hello, world"
```

### cel

Computes a value with a CEL expression.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `expr` | text | **an error** | The expression, in the language that `if` and `while` use too. It sees the state of the run as `state`. |
| `strict` | true or false | `false` | Fails the step when the expression names something that isn't in the state. Without it, the result is empty (`null`) and the step has a warning. It can't be a text, so a template can't give it. |
| `schema` | mapping | nothing | A JSON Schema, which says what the result has to look like. A result that doesn't fit fails the step. |

```yaml
- type: tool
  name: total
  provider: cel
  params:
    expr: "[3, 4, 5].map(n, n * 2)"
```

### clock

Tells the time.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `format` | text | `%Y-%m-%dT%H:%M:%S%z` | How to write the time, with the codes of `strftime`: `%Y-%m-%d` is the date. |
| `timezone` | text | `UTC` | The time zone, such as `Europe/Berlin`. |
| `epoch` | true or false | `false` | Gives the seconds since 1970 as a number. `format` then does nothing. |

```yaml
- type: tool
  name: today
  provider: clock
  params:
    format: "%Y-%m-%d"
    timezone: Europe/Berlin
```

### diff_patch

Compares two texts, or applies a patch.

`patch` needs the program `patch`; `diff` needs nothing. Both `cof` and electricity run it.

| `mode` | What it does |
| --- | --- |
| `diff` | Compares two texts, and gives the lines that differ as a unified diff. |
| `patch` | Changes a file as a diff says. It runs the program `patch`. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `diff` | What to do. One of `diff` or `patch`. |
| `from` | text | `diff` | **an error** | The old text, or the path of its file (see `from_path`). |
| `to` | text | `diff` | **an error** | The new text, or the path of its file (see `to_path`). |
| `from_path` | true or false | `diff` | `false` | `from` is the path of a file to read. |
| `to_path` | true or false | `diff` | `false` | `to` is the path of a file to read. |
| `context` | whole number | `diff` | `3` | How many unchanged lines to show around each change. |
| `from_label` | text | `diff` | `a` | What the diff calls the old text. |
| `to_label` | text | `diff` | `b` | What the diff calls the new text. |
| `patch` | text | `patch` | **an error** | The diff to apply. |
| `target` | text | `patch` | **an error** | The path of the file to change. |

```yaml
- type: tool
  name: changes
  provider: diff_patch
  params:
    from: "one\ntwo\n"
    to: "one\nthree\n"
```

### hash

Computes a checksum.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `input` | text | **an error** | The text, or the path of a file (see `from_path`). |
| `algorithm` | text | `sha256` | How to compute it. `md5` and `sha1` can tell whether a file has changed, but aren't safe for secrets. One of `md5`, `sha1`, `sha224`, `sha256`, `sha384`, `sha512`, `sha3_256`, `sha3_512`, `blake2b` or `blake2s`. |
| `from_path` | true or false | `false` | `input` is the path of a file to read. |
| `encoding` | text | `utf-8` | The character encoding of the text. A file is read as it is. |
| `output_format` | text | `hex` | How to write the checksum. One of `hex` or `base64`. |

```yaml
- type: tool
  name: checksum
  provider: hash
  params:
    input: download.zip
    from_path: true
```

### hex

Encodes and decodes hexadecimal.

Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `encode` | Turns text into hexadecimal digits. |
| `decode` | Turns hexadecimal digits back into text. What isn't a letter or a digit is skipped. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `encode` | What to do. One of `encode` or `decode`. |
| `input` | text | all | **an error** | The text to encode, or the digits to decode. |
| `encoding` | text | all | `utf-8` | The character encoding of the plain text. |
| `separator` | text | `encode` | none | One character to put between every two digits, such as `:`. |

```yaml
- type: tool
  name: digits
  provider: hex
  params:
    input: "Hello"
    separator: ":"
```

### json

Reads, writes and picks from JSON.

Both `cof` and electricity run it.

| `mode` | What it does |
| --- | --- |
| `parse` | Reads JSON text, and gives the value in it. |
| `stringify` | Writes a value as JSON text. |
| `extract` | Gives one part of a value, found by its path. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `parse` | What to do. One of `parse`, `stringify` or `extract`. |
| `input` | anything | all | **an error** in `parse`, otherwise `null` | With `parse`, the JSON text. With `stringify`, any value. With `extract`, a value, or JSON text. |
| `path` | text | `extract` | **an error** | Where the part is: names with dots between them, and places in a list in brackets, such as `user.pets[0].name`. |
| `indent` | whole number | `stringify` | everything on one line | How many spaces to indent each level with. |
| `default` | anything | `extract` | `null` | What to give when there is nothing at `path`. |

```yaml
- type: tool
  name: first_pet
  provider: json
  params:
    mode: extract
    input: '{"user": {"pets": [{"name": "Rex"}]}}'
    path: user.pets[0].name
```

### math

Works out an arithmetic expression.

Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `expression` | text | **an error** | Numbers, brackets, and `+`, `-`, `*`, `/`, `//` (without the rest), `%` (only the rest) and `**` (to the power of). |

```yaml
- type: tool
  name: price
  provider: math
  params:
    expression: "(19.90 * 3) * 1.19"
```

### regex

Searches or replaces with a regular expression.

Both `cof` and electricity run it.

| `mode` | What it does |
| --- | --- |
| `findall` | Gives everything that fits, as a list. |
| `search` | Gives the first thing that fits, anywhere in the text, or `null`. |
| `match` | Like `search`, but only at the start of the text. |
| `sub` | Replaces what fits, and gives the new text. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `findall` | What to do. One of `findall`, `search`, `match` or `sub`. |
| `pattern` | text | all | **an error** | The regular expression, as Python writes them. |
| `input` | text | all | **an error** | The text to search. |
| `flags` | list of texts | all | none | How to read the pattern: `IGNORECASE` makes upper and lower case the same, `MULTILINE` lets `^` and `$` fit at every line, `DOTALL` lets `.` fit a line break too, `VERBOSE` allows spaces and comments in the pattern, `ASCII` keeps `\w` and the like to plain English letters. One of `IGNORECASE`, `MULTILINE`, `DOTALL`, `VERBOSE` or `ASCII`. |
| `replacement` | text | `sub` | **an error** | What to put in place of what fits. `\1` is the first group of the pattern. |
| `count` | whole number | `sub` | `0` | How many to replace at most; `0` is all of them. |

```yaml
- type: tool
  name: numbers
  provider: regex
  params:
    pattern: "[0-9]+"
    input: "3 apples and 12 pears"
```

### sed

Runs a `sed` script over text.

It runs `sed` or `gsed`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | The `sed` script, then the files to read. Without a file it reads `stdin`. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: in_english
  provider: sed
  params:
    args: ["s/colour/color/g"]
    stdin: "My favourite colour is blue."
```

### uuid

Makes a unique identifier.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `version` | whole number | `4` | How to make it: `4` is random, `1` is from the time and this computer, `5` is always the same for the same `name`. One of `1`, `4` or `5`. |
| `namespace` | text | **an error** with `version: 5` | What kind of name `name` is: `dns`, `url`, `oid`, `x500`, or an identifier of your own. Only with `version: 5`. |
| `name` | text | **an error** with `version: 5` | The name to make the identifier from. Only with `version: 5`. |
| `count` | whole number | `1` | How many to make. More than one come as a list. |
| `hex` | true or false | `false` | Leaves out the dashes. |

```yaml
- type: tool
  name: ticket
  provider: uuid
  params: {}
```

### validate_yaml

Checks a Circuitry document.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `yaml` | text | an empty document, which has an error | The document. |
| `strip_fences` | true or false | `true` | Takes away the marks that a model often puts around YAML (three backticks, and lone `---` lines). |
| `compile` | true or false | `true` | Checks the meaning too, for instance that no two steps have the same name, and not only the form. |
| `max_errors` | whole number | `20` | How many errors to give at most, and how many warnings. |

```yaml
- type: tool
  name: verdict
  provider: validate_yaml
  params:
    yaml: "{{{prime.draft.value}}}"
```

## Files and archives

[`7z`](#7z), [`csv`](#csv), [`fs`](#fs), [`gzip`](#gzip), [`tar`](#tar), [`zip`](#zip)

### 7z

Packs and unpacks 7-Zip archives.

It runs `7z`, `7za` or `7zz`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What to do (`a` packs, `x` unpacks, `l` lists), the archive, then the files. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: pack
  provider: 7z
  params:
    args: ["a", "reports.7z", "reports"]
```

### csv

Reads and writes CSV.

Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `parse` | Reads CSV text, and gives a list with one entry for each row. |
| `write` | Makes CSV text from a list of rows. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `parse` | What to do. One of `parse` or `write`. |
| `input` | text or list | all | **an error** | With `parse`, the CSV text, or the path of a file (see `from_path`). With `write`, the rows: a list of mappings, or a list of lists. |
| `delimiter` | text | all | `,` | The character between two cells. |
| `has_header` | true or false | `parse` | `true` | The first row has the names of the columns, and each row becomes a mapping. With `false`, each row is a list. |
| `from_path` | true or false | `parse` | `false` | `input` is the path of a file to read. |
| `header` | list of texts | `write` | the names in the rows, when they are mappings; otherwise no header | The names of the columns, in their order. |

```yaml
- type: tool
  name: rows
  provider: csv
  params:
    mode: parse
    input: people.csv
    from_path: true
```

### fs

Reads, writes, lists and deletes files.

Both `cof` and electricity run it.

| `mode` | What it does |
| --- | --- |
| `read` | Gives the text of a file. |
| `write` | Writes a file. One that is there is replaced. |
| `append` | Adds to the end of a file. |
| `list` | Gives the names of what is in a folder. |
| `stat` | Gives the size of a file or folder, when it was changed, and which of the two it is. |
| `exists` | Says whether something is there. |
| `delete` | Deletes a file or a folder. Nothing there is no error. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `read` | What to do. One of `read`, `write`, `append`, `list`, `stat`, `exists` or `delete`. |
| `path` | text | all | **an error** | The path of the file or folder. |
| `content` | text | `write`, `append` | **an error** | The text to write. |
| `encoding` | text | `read`, `write`, `append` | `utf-8` | The character encoding of the file. |
| `create_dirs` | true or false | `write`, `append` | `true` | Makes the folders on the way to the file that aren't there yet. |
| `recursive` | true or false | `delete` | `false` | Allows a folder to be deleted, with everything in it. |

```yaml
- type: tool
  name: notes
  provider: fs
  params:
    mode: read
    path: notes.txt
```

### gzip

Compresses and expands gzip.

Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `compress` | Makes something smaller. Without a file, the result is Base64 text. |
| `decompress` | Brings it back. Without a file, `input` has to be Base64 text. |

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `mode` | text | `compress` | What to do. One of `compress` or `decompress`. |
| `input` | text | **an error** | The text, or the path of a file (see `from_path`). |
| `from_path` | true or false | `false` | `input` is the path of a file, and the result goes to the file `output`. |
| `output` | text | **an error** with `from_path: true` | The path of the new file. Only with `from_path: true`. |
| `encoding` | text | `utf-8` | The character encoding of the plain text. Only with `from_path: false`. |

```yaml
- type: tool
  name: smaller
  provider: gzip
  params:
    mode: compress
    from_path: true
    input: report.txt
    output: report.txt.gz
```

### tar

Packs and unpacks tar archives.

Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `create` | Packs files and folders into a new archive. |
| `extract` | Unpacks an archive. |
| `list` | Gives the names of what is in an archive. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `create` | What to do. One of `create`, `extract` or `list`. |
| `archive` | text | all | **an error** | The path of the archive. |
| `sources` | list of texts | `create` | **an error** | The paths of what to pack. |
| `arcnames` | list of texts | `create` | the last part of each path | What to call each of the `sources` in the archive, in the same order. |
| `compression` | text | `create` | an empty text | How to make the archive smaller. Without it, it isn't compressed. One of an empty text, `gz`, `bz2` or `xz`. |
| `destination` | text | `extract` | `.` | The folder to unpack into. |

```yaml
- type: tool
  name: backup
  provider: tar
  params:
    mode: create
    archive: backup.tar.gz
    sources: [notes, photos]
    compression: gz
```

### zip

Packs and unpacks zip archives.

Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `create` | Packs files and folders into a new archive. |
| `extract` | Unpacks an archive. |
| `list` | Gives the names of what is in an archive. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `create` | What to do. One of `create`, `extract` or `list`. |
| `archive` | text | all | **an error** | The path of the archive. |
| `sources` | list of texts | `create` | **an error** | The paths of what to pack. |
| `arcnames` | list of texts | `create` | the last part of each path | What to call each of the `sources` in the archive, in the same order. |
| `destination` | text | `extract` | `.` | The folder to unpack into. |

```yaml
- type: tool
  name: unpacked
  provider: zip
  params:
    mode: extract
    archive: photos.zip
    destination: photos
```

## Code

[`docker`](#docker), [`gh`](#gh), [`git`](#git), [`kubectl`](#kubectl), [`linter`](#linter), [`pytest`](#pytest), [`ripgrep`](#ripgrep)

### docker

Runs `docker`.

It runs the program `docker`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `docker`: the subcommand and its options. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: containers
  provider: docker
  params:
    args: ["ps", "--all"]
```

### gh

Runs `gh`, GitHub's command line.

It runs the program `gh`, which has to be on your computer. Log in once with `gh auth login`. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `gh`: the subcommand and its options. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: open_pulls
  provider: gh
  params:
    args: ["pr", "list", "--json", "number,title"]
    parse: json
```

### git

Runs `git`.

It runs the program `git`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `git`: the subcommand and its options. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: last_commits
  provider: git
  params:
    args: ["log", "--oneline", "-10"]
    cwd: ./my-project
```

### kubectl

Runs `kubectl`.

It runs the program `kubectl`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `kubectl`: the subcommand and its options. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: pods
  provider: kubectl
  params:
    args: ["get", "pods", "-o", "json"]
    parse: json
```

### linter

Runs `ruff` or `eslint`.

It runs `ruff` or `eslint`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `ruff` or `eslint`: options, and the files to check. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: lint
  provider: linter
  params:
    args: ["check", "src"]
    allow_nonzero: true
```

### pytest

Runs `pytest`.

It runs the program `pytest`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `pytest`: options, and the tests to run. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: tests
  provider: pytest
  params:
    args: ["-q", "tests"]
    allow_nonzero: true
```

### ripgrep

Searches files with `rg`.

It runs the program `rg`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `rg`: options, the pattern to look for, and where. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: todos
  provider: ripgrep
  params:
    args: ["--line-number", "TODO", "src"]
    allow_nonzero: true  # rg says 1 when it finds nothing
```

## Programs, agents and other tools

[`agent`](#agent), [`ask`](#ask), [`mcp`](#mcp), [`python_eval`](#python_eval), [`service`](#service), [`shell`](#shell)

### agent

Gives a task to pi or Claude Code.

It needs `pi` or `claude` on your computer, and you have to be logged in there. Both `cof` and electricity run it. [Its own page](plugins/agent.md) has more.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `prompt` | text or mapping | **an error** | The task. It can also be read from a file that a step before has written: `{file: {from: <state path>}, within: <folder>}`. |
| `engine` | text | the one in your config, else `pi` | Which program does the work. One of `pi` or `claude_code`. |
| `cwd` | text | the working folder | The folder to work in. |
| `model` | text | the program's own choice | Which model to use, by the name that the program has for it. |
| `thinking` | text | pi's own choice | How much pi lets the model think, such as `low` or `high`. Only with `engine: pi`. |
| `permission_mode` | text | `dontAsk` with `tools`, otherwise Claude Code's own choice | What Claude Code may do without asking, such as `plan` or `acceptEdits`. Only with `engine: claude_code`. |
| `trust_project_settings` | true or false | `false` | Lets Claude Code use the settings that the project itself brings, which can start programs. Only with `engine: claude_code`. |
| `tools` | list of texts | all that the program has | The only tools that the agent may use, by the names that the program has for them. |
| `exclude_tools` | list of texts | none | Tools that the agent may not use. |
| `session` | text | a new session | Goes on with an earlier session: the `meta.raw.session_id` of its step. |
| `extra_args` | list of texts | none | More options for the program, as on its command line. |
| `env` | mapping | none | Environment variables to set for the program. |
| `unset_env` | list of texts | `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` | Environment variables that the program doesn't get to see. |
| `result_file` | text | **an error** with `result_schema`, otherwise `value` is the agent's last answer | A JSON file that the agent has to write. What is in it is then the step's `value`. |
| `result_schema` | mapping | any JSON will do | A JSON Schema, which says what `result_file` has to look like. If it doesn't fit, the agent gets one chance to repair it. |
| `transcript` | text | a file in a temporary folder | The file to write what the agent did into. |

```yaml
- type: tool
  name: fix
  provider: agent
  timeout_ms: 1800000
  params:
    engine: claude_code
    cwd: ./my-project
    prompt: "The tests in tests/test_dates.py fail. Find out why, and repair it."
```

### ask

Asks a person a question, and waits for the answer.

You answer in the terminal that the run was started in, or with `cof answer` from another one. `--answers` takes the answers from a file, and `--no-ask` the defaults. A plan that a model makes during a run can only ask where the document says `allow_tools: [ask]`. Both `cof` and electricity run it. [Its own page](plugins/ask.md) has more.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `question` | text | see below | What to ask. The answer is the value of the step. |
| `fields` | mapping | see below | A form with 1 to 100 fields. The value of the step has the answer to each one under its name. |
| `title` | text | the `question`, or the name of the step | One line above the form. |
| `details` | text | nothing | A text to read before answering, over several lines. |
| `countdown` | text or true or false | `false` | How long to wait for a person before the defaults count: `90s`, `20m`, `2h`, `1h30m`, `1d`, or `true` for an hour. Without it, the run waits as long as it takes. |
| `type` | text | the type of the `options`, else `string` | What kind of value the answer is. `array` is a list, for more than one answer. One of `string`, `integer`, `number`, `boolean` or `array`. Only with `question`. |
| `options` | list | nothing | What to choose from, 1 to 1000: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false. Only with `question`. |
| `other` | true or false | `false` | Allows an answer of one's own, too. It can't be a text, so a template can't give it. Only with `options`. |
| `order` | true or false | `false` | Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`. It can't be a text, so a template can't give it. Only with `type: array`. |
| `lines` | whole number | nothing | How many lines there are to write a text in, 1 to 50. Not with `options`. Only with `question`. |
| `min` | number | nothing | The least that a number can be, or the fewest entries of an `array`. Only with `question`. |
| `max` | number | nothing | The most that a number can be, or the most entries of an `array`. Only with `question`. |
| `format` | text | nothing | What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`. One of `date`, `time`, `date-time`, `file` or `folder`. Only with `question`. |
| `default` | anything | nothing | The answer when nobody gives one. It has to be one that the field takes. Only with `question`. |
| `required` | true or false | `true` | Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`. It can't be a text, so a template can't give it. Only with `question`. |

Exactly one of `question` or `fields` has to be there.

You choose the names in `fields`. Under each name there can be:

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `question` | text | the field's name | What to ask. |
| `type` | text | the type of the `options`, else `string` | What kind of value the answer is. `array` is a list, for more than one answer. One of `string`, `integer`, `number`, `boolean` or `array`. |
| `options` | list | nothing | What to choose from, 1 to 1000: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false. |
| `other` | true or false | `false` | Allows an answer of one's own, too. It can't be a text, so a template can't give it. Only with `options`. |
| `order` | true or false | `false` | Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`. It can't be a text, so a template can't give it. Only with `type: array`. |
| `lines` | whole number | nothing | How many lines there are to write a text in, 1 to 50. Not with `options`. |
| `min` | number | nothing | The least that a number can be, or the fewest entries of an `array`. |
| `max` | number | nothing | The most that a number can be, or the most entries of an `array`. |
| `format` | text | nothing | What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`. One of `date`, `time`, `date-time`, `file` or `folder`. |
| `default` | anything | nothing | The answer when nobody gives one. It has to be one that the field takes. |
| `required` | true or false | `true` | Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`. It can't be a text, so a template can't give it. |
| `when` | text | it is always asked | An expression in CEL that reads the fields before this one by their names, such as `what == 'change'`. When it is false, the field isn't asked, and its answer is `null`. |
| `page` | text | nothing | The name of the page that the field is on, for a form with several pages. |

An entry of `options` can be a mapping, with:

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `value` | anything | **an error** | What the answer is when this one is chosen: a text, a number, or true or false. |
| `label` | text | the `value` | What the person sees. |
| `description` | text | nothing | A sentence that says more about it. |
| `preview` | text | nothing | A longer text to look at before choosing, over several lines. |

```yaml
- type: tool
  name: publish
  provider: ask
  params:
    question: Publish these notes?
    options: [publish, stop]
    default: stop
```

### mcp

Calls a tool on an MCP server.

The server has to be in your config, under `runtime.plugins.mcp.servers`. Only `cof` runs it: electricity doesn't have it yet.

| `operation` | What it does |
| --- | --- |
| `call` | Calls one of the server's tools. |
| `list_tools` | Gives the tools that the server has, each with what it takes. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `operation` | text | all | `call` | What to do. One of `call` or `list_tools`. |
| `server` | text | all | **an error** | Which server, by its name in your config. |
| `tool` | text | `call` | **an error** | Which of the server's tools. |
| `arguments` | mapping | `call` | none | What the server's tool takes, by name. |
| `parse` | text | `call` | `auto` | How to read the answer: `json`, `text`, or `auto`, which takes data when there is some and text otherwise. One of `auto`, `json` or `text`. |
| `fail_on_error` | true or false | `call` | `true` | Fails the step when the server says that its tool failed. With `false` the step goes on, and `meta.raw.is_error` says it. |

```yaml
- type: tool
  name: issues
  provider: mcp
  params:
    server: github
    tool: search_issues
    arguments:
      q: "is:open label:bug"
```

### python_eval

Evaluates restricted Python.

It needs the library `RestrictedPython` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `eval` | Works out one expression, and gives its value. |
| `exec` | Runs several lines, and gives what they put in the variable `result`. |

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `mode` | text | `eval` | What to do. One of `eval` or `exec`. |
| `code` | text | **an error** | The Python. It can't import anything, and can't reach files, the network or other programs. |
| `inputs` | mapping | none | Values for the code, by the name of the variable. A name can't start with `_`. |

```yaml
- type: tool
  name: longest
  provider: python_eval
  params:
    code: "max(words, key=len)"
    inputs:
      words: [sun, moon, star]
```

### service

Starts a background process, and stops it.

It works on Linux and macOS, not on Windows. Both `cof` and electricity run it. [Its own page](plugins/service.md) has more.

| `action` | What it does |
| --- | --- |
| `start` | Starts a program that keeps running, and waits until it is ready. |
| `stop` | Stops it again. |
| `status` | Says whether it is running. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `action` | text | all | **an error** | What to do. One of `start`, `stop` or `status`. |
| `name` | text | all | **an error** | What to call the service. `stop` and `status` find it by this name. Letters, digits, `_`, `.` and `-`. |
| `namespace` | text | all | none | Keeps two services with the same `name` apart, for instance one for each project. |
| `command` | list of texts or text | `start` | **an error** | The program and what comes after it, one text for each word. With `shell: true`, one text. A plan that a model makes during a run can only start programs that your config or a `shell` step of your own document allows. |
| `shell` | true or false | `start` | `false` | Has `/bin/sh` run the `command`, so that it can have pipes and the like. `params_json` can't set it. A plan that a model makes during a run can't use it. |
| `cwd` | text | `start` | the working folder | The folder to run it in. |
| `env` | mapping | `start` | none | Environment variables to set for it. A plan that a model makes during a run can't set `PATH`, or one that starts with `LD_` or `DYLD_`. |
| `ports` | list of whole numbers | `start` | none | The ports it will listen on. The step fails when one is taken. |
| `ready` | text or whole number | `start` | ready as soon as it has started | How to tell that it is ready: an address that answers, or a port on this computer that is open. |
| `ready_timeout_ms` | milliseconds | `start` | `60000` | How long to wait for `ready`. |
| `log` | text | `start` | a file in the tool's own folder | The file for what it prints. |
| `grace_ms` | milliseconds | `start`, `stop` | `5000` | How long it has to end by itself before it is made to. With `start`, this is for a service that didn't get ready. |

```yaml
- type: tool
  name: server
  provider: service
  params:
    action: start
    name: docs
    command: [python3, -m, http.server, "8000"]
    ready: http://localhost:8000
```

### shell

Runs one program from a list of allowed ones.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `command` | text | **an error** | The name of the program, without a path. It has to be in `allowed_commands`. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |
| `args` | list of texts | nothing | What comes after the program, one text for each word. There is no shell, so `\|`, `>` and `*` mean nothing special. |
| `allowed_commands` | list of texts | `ls`, `cat`, `head`, `tail`, `wc`, `echo`, `pwd` and `date` | The programs that the step may run, in place of the default ones. Your config can allow fewer, never more. Write them out: a template, a `{from: ...}` and `params_json` can't set them. A plan that a model makes during a run can only name programs that your config or a `shell` step of your own document allows. |

```yaml
- type: tool
  name: lines
  provider: shell
  params:
    command: wc
    args: ["-l", "notes.txt"]
```

## The internet

[`http`](#http), [`playwright`](#playwright), [`rss`](#rss), [`screenshot`](#screenshot), [`weather`](#weather), [`web_fetch`](#web_fetch), [`web_search`](#web_search), [`webhook`](#webhook), [`wikipedia`](#wikipedia), [`yt_dlp`](#yt_dlp)

### http

Sends a request, or downloads a file.

Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `url` | text | **an error** | The address, with `http://` or `https://`. |
| `method` | text | `GET` | What kind of request: `GET` reads, `POST` sends something, and there are `PUT`, `PATCH`, `DELETE` and others. |
| `headers` | mapping | none | Headers to send along, by name. A key goes here as `{secret: <name>}`, with a name from `runtime.secrets` in your config, so that it never stands in the document. A document from a library, and a plan that a model makes during a run, can't name a secret. |
| `params` | mapping | nothing | What to add to the address after the `?`, by name. |
| `json` | anything | nothing | What to send, as JSON. |
| `body` | text | nothing | What to send, as it is. |
| `parse` | text | `auto` | How to read the answer: `json`, `text`, or `auto`, which reads it as JSON when the server says that it is. With `save_to`, it can only be `auto`. One of `auto`, `json` or `text`. |
| `fail_on_error` | true or false | `true` | Fails the step when the server answers with an error (400 or more). With `false` the step goes on, and `meta.status_code` has the number. |
| `redirects` | text | `strip_auth` when a header has a secret, otherwise `follow` | What to do when the server points to another address: `follow` goes there, `never` doesn't and fails the step, `strip_auth` goes there without your key, and only over `https`. One of `follow`, `never` or `strip_auth`. |
| `save_to` | text | nothing | The file to save the answer in, as a path inside the working folder (or inside `within`). A document from a library, and a plan that a model makes during a run, can't save a file with this tool. |
| `within` | text | the working folder | The full path of the folder that `save_to` is in. Only with `save_to`. A document from a library, and a plan that a model makes during a run, can't set it, and neither can `params_json`. |
| `overwrite` | true or false | `false` | Replaces the file when it is already there. Without it, the step fails then. Only with `save_to`. |
| `max_bytes` | whole number | `104857600` | The largest answer to save, in bytes. A larger one fails the step. Only with `save_to`. |

`json` and `body` can't stand in the same step.

```yaml
- type: tool
  name: repo
  provider: http
  params:
    url: https://api.github.com/repos/kenankstipek/circuitry
    parse: json
```

### playwright

Drives a browser.

It needs the library `playwright` ([how to add a library](#how-to-add-a-library)). It also needs a browser, which you get once. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `text` | Gives the text that a person sees on the page. |
| `html` | Gives the page's HTML, after its scripts have run. |
| `steps` | Clicks, types and reads, one step after the other, and gives what the last `extract` found. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `text` | What to do. One of `text`, `html` or `steps`. |
| `url` | text | all | **an error** | The address of the page. |
| `steps` | list of mappings | `steps` | **an error** | What to do on the page. Each one has an `action` (`click`, `fill`, `wait_for` or `extract`) and a `selector`, which says where as in CSS. `fill` takes a `value`. `extract` takes an `attribute`: `text`, `html`, or one of the element's own, such as `href`. |
| `browser` | text | all | `chromium` | Which browser to use. One of `chromium`, `firefox` or `webkit`. |
| `headless` | true or false | all | `true` | Runs the browser without a window. |
| `user_agent` | text | all | the browser's own | What the browser says that it is. |

```yaml
- type: tool
  name: headline
  provider: playwright
  params:
    url: https://example.com
    mode: steps
    steps:
      - {action: extract, selector: h1}
```

### rss

Reads an RSS or Atom feed.

It needs the library `feedparser` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `url` | text | **an error** | The address of the feed, or the path of a file. |
| `limit` | whole number | all of them | How many entries to give at most. |

```yaml
- type: tool
  name: news
  provider: rss
  params:
    url: https://hnrss.org/frontpage
    limit: 5
```

### screenshot

Takes a picture of a web page.

It needs the library `playwright` ([how to add a library](#how-to-add-a-library)). It also needs a browser, which you get once. Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `url` | text | **an error** | The address of the page. |
| `output` | text | **an error** | The path of the new picture. Its ending, `.png` or `.jpeg`, says what kind. |
| `full_page` | true or false | `true` | Takes the whole page. With `false`, only what fits in the window. |
| `viewport` | mapping | 1280 by 720 | The size of the window, as `width` and `height` in pixels. |
| `wait_for` | text | doesn't wait | Waits until this is on the page before it takes the picture. It is a CSS selector, such as `#chart`. |

```yaml
- type: tool
  name: picture
  provider: screenshot
  params:
    url: https://example.com
    output: example.png
```

### weather

Looks up the weather.

It runs the program `curl`, which has to be on your computer. Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `location` | text | where your internet address is | A city, the code of an airport, or a place as `@latitude,longitude`. |
| `format` | text | a small picture of the weather, in letters | What to say, with the codes of wttr.in: `%C` is the sky, `%t` the temperature. |
| `json` | true or false | `false` | Gives the whole forecast as data. |

`format` and `json: true` can't stand in the same step.

```yaml
- type: tool
  name: weather
  provider: weather
  params:
    location: Lisbon
    format: "%C, %t"
```

### web_fetch

Reads the main text of a web page.

It needs the libraries `requests` and `trafilatura` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `text` | Gives the main text, without menus and ads. |
| `markdown` | The same, with its headings and links as Markdown. |
| `html` | Gives the whole page as the server sent it. |
| `json` | Reads the answer as JSON. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `text` | What to do. One of `text`, `markdown`, `html` or `json`. |
| `url` | text | all | **an error** | The address of the page. |
| `timeout_ms` | milliseconds | all | as long as the step has | How long to wait for the server, each time that it is quiet. It can't be longer than the step has. |
| `user_agent` | text | all | `circuitry/0.1 (+https://github.com/kenankstipek/circuitry)` | What to tell the server about who asks. |
| `include_images` | true or false | `text`, `markdown` | `false` | Keeps the links to pictures. |
| `fail_on_error` | true or false | all | `true` | Fails the step when the server answers with an error (400 or more). With `false` the step goes on, and `meta.status_code` has the number. |

```yaml
- type: tool
  name: article
  provider: web_fetch
  params:
    url: https://example.com
    mode: markdown
```

### web_search

Searches the web.

It runs the program `curl`, which has to be on your computer. `brave`, `tavily` and `exa` need a key in `BRAVE_API_KEY`, `TAVILY_API_KEY` or `EXA_API_KEY`. `searxng` needs a server of your own. `duckduckgo` needs nothing, but only knows short facts. Only `cof` runs it: electricity doesn't have it yet. [Its own page](plugins/web_search.md) has more.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `query` | text | **an error** | What to look for. |
| `engine` | text | the one in your config, else the first whose key you have, else your SearXNG server, else `duckduckgo` | Who to ask. One of `brave`, `tavily`, `exa`, `searxng` or `duckduckgo`. |
| `max_results` | whole number | `5` | How many pages to give at most: 20 is the most with `brave` and `tavily`, 100 with `exa`. Only when `engine` is `brave`, `tavily`, `exa` or `searxng`. |
| `recency` | text | of any age | Only pages from the last day, week, month or year. One of `day`, `week`, `month` or `year`. Only when `engine` is `brave`, `tavily`, `exa` or `searxng`. |
| `include_domains` | list of texts | all sites | Only pages from these sites, such as `example.com`. Only when `engine` is `brave`, `tavily` or `exa`. |
| `exclude_domains` | list of texts | none | No pages from these sites. Only when `engine` is `brave`, `tavily` or `exa`. |
| `base_url` | text | the one in your config | The address of your SearXNG server. Without an `engine`, any address to ask. Only when `engine` is `searxng` or `duckduckgo`. |
| `query_param` | text | `q` | What an address of your own calls the text to look for. Only with `engine: duckduckgo`. |
| `extra_params` | mapping | none | More for the engine, by its own names, such as `country`. They win over the ones above. |

```yaml
- type: tool
  name: found
  provider: web_search
  params:
    query: "how long do honeybees live"
    max_results: 3
```

### webhook

Posts to a webhook.

It needs the library `requests` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `url` | text | **an error** | The address of the webhook. |
| `method` | text | `POST` | What kind of request to send. |
| `json` | anything | nothing | What to send, as JSON. |
| `data` | anything | nothing | What to send, as a form (a mapping) or as it is (a text). |
| `headers` | mapping | none | Headers to send along, by name. |
| `params` | mapping | nothing | What to add to the address after the `?`, by name. |
| `retries` | whole number | `0` | How often to try again when the server can't be reached or has an error of its own (500 to 599). It waits longer each time. |
| `fail_on_error` | true or false | `true` | Fails the step when the server answers with an error (400 or more). With `false` the step goes on, and `meta.status_code` has the number. |

`json` and `data` can't stand in the same step.

```yaml
- type: tool
  name: tell
  provider: webhook
  params:
    url: https://example.com/hooks/done
    json: {status: finished}
```

### wikipedia

Reads a Wikipedia article.

It needs the library `wikipedia-api` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `summary` | Gives the first paragraphs. |
| `text` | Gives the whole article as text. |
| `sections` | Gives the article section by section, each with its title. |

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `mode` | text | `summary` | What to do. One of `summary`, `text` or `sections`. |
| `title` | text | **an error** | The title of the article. An article that isn't there gives `null`. |
| `language` | text | `en` | Which Wikipedia, by the code of its language, such as `de`. |
| `user_agent` | text | `circuitry/0.1 (https://github.com/kenankstipek/circuitry)` | What to tell Wikipedia about who asks. Its rules want a name and an address. |

```yaml
- type: tool
  name: about_bees
  provider: wikipedia
  params:
    title: Honey bee
```

### yt_dlp

Downloads video and audio with `yt-dlp`.

It runs the program `yt-dlp`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `yt-dlp`: options, and the address of the video. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: about_the_video
  provider: yt_dlp
  params:
    args: ["--dump-json", "https://www.youtube.com/watch?v=jNQXAC9IVRw"]
    parse: json
```

## Messages and services

[`discord`](#discord), [`email_smtp`](#email_smtp), [`gcalendar`](#gcalendar), [`gdrive`](#gdrive), [`github`](#github), [`jira`](#jira), [`linear`](#linear), [`notion`](#notion), [`slack`](#slack)

### discord

Posts to Discord.

It needs the library `discord.py` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `webhook_url` | text | **an error** | The address of the channel's webhook. Discord shows it in the settings of the channel. |
| `content` | text | **an error** | The message. |
| `username` | text | the webhook's own | The name to post under. |
| `avatar_url` | text | the webhook's own | The address of a picture to show beside the name. |
| `tts` | true or false | `false` | Has Discord read the message aloud. |

```yaml
- type: tool
  name: tell
  provider: discord
  params:
    webhook_url: "{{{input.webhook}}}"
    content: "The report is ready."
```

### email_smtp

Sends an email.

Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `host` | text | **an error** | The mail server to send it with. |
| `port` | whole number | `587` | The port of the mail server. |
| `username` | text | doesn't log in | The name to log in with. |
| `password` | text | **an error** with `username` | The password to log in with. Only with `username`. |
| `use_tls` | true or false | `true` | Encrypts the connection. |
| `from_addr` | text | **an error** | Whose email it is. |
| `to` | text or list of texts | **an error** | Who gets it: one address, or a list. |
| `cc` | text or list of texts | nobody | Who gets a copy. |
| `bcc` | text or list of texts | nobody | Who gets a copy that the others don't see. |
| `subject` | text | an empty text | The line above the email. |
| `body` | text | **an error** | The email itself. |
| `content_type` | text | `text/plain` | What the `body` is: plain text, or HTML. One of `text/plain` or `text/html`. |

```yaml
- type: tool
  name: send
  provider: email_smtp
  params:
    host: smtp.example.com
    username: "{{{input.user}}}"
    password: "{{{input.password}}}"
    from_addr: reports@example.com
    to: [ann@example.com]
    subject: The weekly report
    body: "{{{prime.report.value}}}"
```

### gcalendar

Reads and writes Google Calendar.

It needs the libraries `google-api-python-client` and `google-auth` ([how to add a library](#how-to-add-a-library)). It reads `GOOGLE_APPLICATION_CREDENTIALS` from the environment. The variable has the path of the key file of a Google service account, and the calendar has to be shared with that account. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `list_events` | Gives the events of a calendar, the earliest first. |
| `create_event` | Makes a new event. |
| `delete_event` | Deletes an event. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `list_events` | What to do. One of `list_events`, `create_event` or `delete_event`. |
| `calendar_id` | text | all | `primary` | Which calendar. Google shows its id in the calendar's settings. |
| `time_min` | text | `list_events` | no limit | Only events that end after this time, such as `2026-05-01T00:00:00Z`. |
| `time_max` | text | `list_events` | no limit | Only events that start before this time. |
| `max_results` | whole number | `list_events` | `50` | How many events to give at most. |
| `summary` | text | `create_event` | **an error** | The title of the event. |
| `start` | text or mapping | `create_event` | **an error** | When it starts, such as `2026-05-01T09:00:00+02:00`. For a whole day, `{date: "2026-05-01"}`. |
| `end` | text or mapping | `create_event` | **an error** | When it ends, written like `start`. |
| `description` | text | `create_event` | none | More about the event. |
| `event_id` | text | `delete_event` | **an error** | Which event to delete: the `id` that `list_events` gives. |

```yaml
- type: tool
  name: meeting
  provider: gcalendar
  params:
    mode: create_event
    summary: Planning
    start: "2026-05-01T09:00:00+02:00"
    end: "2026-05-01T10:00:00+02:00"
```

### gdrive

Reads and writes Google Drive.

It needs the libraries `google-api-python-client` and `google-auth` ([how to add a library](#how-to-add-a-library)). It reads `GOOGLE_APPLICATION_CREDENTIALS` from the environment. The variable has the path of the key file of a Google service account, and the files have to be shared with that account. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `list` | Gives the names and ids of files. |
| `upload` | Puts a file from this computer into Drive. |
| `download` | Saves a file from Drive on this computer. |
| `delete` | Deletes a file in Drive. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `list` | What to do. One of `list`, `upload`, `download` or `delete`. |
| `query` | text | `list` | all that the account can see | Which files, in Drive's own search language, such as `name contains 'report'`. |
| `page_size` | whole number | `list` | `50` | How many files to give at most. |
| `path` | text | `upload` | **an error** | The path of the file to upload. |
| `name` | text | `upload` | its own name | What to call it in Drive. |
| `parent_id` | text | `upload` | the top folder | The id of the folder in Drive to put it in. |
| `mime_type` | text | `upload` | found out from its name | What kind of file it is, such as `application/pdf`. |
| `file_id` | text | `download`, `delete` | **an error** | Which file: the `id` that `list` gives. |
| `destination` | text | `download` | **an error** | The path to save the file at. |

```yaml
- type: tool
  name: put_in_drive
  provider: gdrive
  params:
    mode: upload
    path: report.pdf
```

### github

Uses GitHub's API.

It needs the library `PyGithub` ([how to add a library](#how-to-add-a-library)). It reads `GITHUB_TOKEN` from the environment. Without the key you can still read public repositories, but not often. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `get_repo` | Gives a repository's description, stars and the like. |
| `list_issues` | Gives a repository's issues. |
| `create_issue` | Opens a new issue. |
| `list_pulls` | Gives a repository's pull requests. |
| `get_pull` | Gives one pull request. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `get_repo` | What to do. One of `get_repo`, `list_issues`, `create_issue`, `list_pulls` or `get_pull`. |
| `repo` | text | all | **an error** | The repository, as `owner/name`. |
| `state` | text | `list_issues`, `list_pulls` | `open` | Which ones to give. One of `open`, `closed` or `all`. |
| `limit` | whole number | `list_issues`, `list_pulls` | `50` | How many to look at. With `list_issues`, pull requests count too and are then left out, so there can be fewer. |
| `title` | text | `create_issue` | **an error** | The title of the new issue. |
| `body` | text | `create_issue` | an empty text | The text of the new issue, in Markdown. |
| `labels` | list of texts | `create_issue` | none | Labels for the new issue. |
| `number` | whole number | `get_pull` | **an error** | The number of the pull request. |

```yaml
- type: tool
  name: open_issues
  provider: github
  params:
    mode: list_issues
    repo: kenankstipek/circuitry
    limit: 10
```

### jira

Reads and writes Jira.

It needs the library `atlassian-python-api` ([how to add a library](#how-to-add-a-library)). It reads `JIRA_URL`, `JIRA_USER` and `JIRA_TOKEN` from the environment. These are the address of your site (`https://acme.atlassian.net`), your email address, and a token that Atlassian gives you. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `get_issue` | Gives one issue. |
| `search` | Gives the issues that a search finds. |
| `create_issue` | Opens a new issue. |
| `transition` | Moves an issue to another status. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `get_issue` | What to do. One of `get_issue`, `search`, `create_issue` or `transition`. |
| `key` | text | `get_issue`, `transition` | **an error** | Which issue, such as `PROJ-123`. |
| `jql` | text | `search` | **an error** | What to search for, in Jira's own search language, such as `project = PROJ AND status = Open`. |
| `fields` | list of texts | `search` | Jira's own choice | Which fields of each issue to give. |
| `project` | text | `create_issue` | **an error** | The key of the project for the new issue, such as `PROJ`. |
| `summary` | text | `create_issue` | **an error** | The title of the new issue. |
| `description` | text | `create_issue` | none | The text of the new issue. |
| `issuetype` | text | `create_issue` | `Task` | What kind of issue, by the names of your project. |
| `status` | text | `transition` | **an error** | The status to move the issue to, such as `Done`. |

```yaml
- type: tool
  name: my_issues
  provider: jira
  params:
    mode: search
    jql: "assignee = currentUser() AND status != Done"
```

### linear

Reads and writes Linear.

It needs the library `requests` ([how to add a library](#how-to-add-a-library)). It reads `LINEAR_API_KEY` from the environment. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `query` | Sends a request of your own in GraphQL, the language of Linear's API. |
| `list_issues` | Gives issues, without a request to write. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query` or `list_issues`. |
| `query` | text | `query` | **an error** | The request, in GraphQL. |
| `variables` | mapping | `query` | none | The values for the variables in the request. |
| `team` | text | `list_issues` | all teams | Only the issues of this team, by its key, such as `ENG`. |
| `state` | text | `list_issues` | any status | Only issues with this status, such as `In Progress`. |
| `limit` | whole number | `list_issues` | `50` | How many issues to give at most. |
| `fail_on_error` | true or false | all | `true` | Fails the step when Linear answers with an error. With `false` the step goes on, and `value` is `null`. |

```yaml
- type: tool
  name: in_progress
  provider: linear
  params:
    mode: list_issues
    team: ENG
    state: In Progress
```

### notion

Reads and writes Notion.

It needs the library `notion-client` ([how to add a library](#how-to-add-a-library)). It reads `NOTION_TOKEN` from the environment. The key is from an integration of yours, and the database has to be shared with it. Only `cof` runs it: electricity doesn't have it yet. [Its own page](plugins/notion.md) has more.

| `mode` | What it does |
| --- | --- |
| `query_database` | Gives the rows of a database. |
| `get_page` | Gives one page. |
| `create_page` | Adds a row to a database. |
| `search` | Looks for pages and databases by their title. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query_database` | What to do. One of `query_database`, `get_page`, `create_page` or `search`. |
| `database_id` | text | `query_database` | see below | Which database, by its id: the long number in its address. |
| `parent_id` | text | `create_page` | see below | Which database to add the row to, by its id. |
| `data_source_id` | text | `query_database`, `create_page` | see below | Which data source, by its id. Only a database with several of them needs it. It takes notion-client 2.6 or later. |
| `page_id` | text | `get_page` | **an error** | Which page, by its id. |
| `properties` | mapping | `create_page` | **an error** | What to write in each column, in the form that Notion's API has for it. |
| `query` | text | `search` | everything | What the title has in it. |
| `filter` | mapping | `query_database` | all of them | Which rows to give, in the form that Notion's API has for it. |
| `sorts` | list of mappings | `query_database` | Notion's own | In what order, in the form that Notion's API has for it. |
| `page_size` | whole number | `query_database`, `search` | `100` | How many to give at most; Notion allows 100. |

In `query_database`, `data_source_id` or `database_id` has to be there. The first one that is there counts.

In `create_page`, `data_source_id` or `parent_id` has to be there. The first one that is there counts.

```yaml
- type: tool
  name: new_row
  provider: notion
  params:
    mode: create_page
    parent_id: "{{{input.database}}}"
    properties:
      Name:
        title:
          - text: {content: "Write the report"}
```

### slack

Posts to Slack.

It needs the library `slack-sdk` ([how to add a library](#how-to-add-a-library)). It reads `SLACK_BOT_TOKEN` from the environment. The key belongs to an app of yours in Slack, which has to be in the channel. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `post_message` | Posts a message. |
| `list_channels` | Gives the channels. |
| `history` | Gives the last messages of a channel. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `post_message` | What to do. One of `post_message`, `list_channels` or `history`. |
| `channel` | text | `post_message`, `history` | **an error** | Which channel: its id, such as `C0123456`. To post, its name (`#general`) is enough. |
| `text` | text | `post_message` | **an error** | The message. |
| `thread_ts` | text | `post_message` | a new message | Answers in the thread of the message with this `ts`. |
| `blocks` | list of mappings | `post_message` | only `text` | The message with a layout, in the form that Slack's Block Kit has for it. |
| `limit` | whole number | `list_channels`, `history` | 100 with `list_channels`, 50 with `history` | How many to give at most. |

```yaml
- type: tool
  name: tell
  provider: slack
  params:
    channel: "#general"
    text: "The report is ready."
```

## Databases and storage

[`postgres`](#postgres), [`s3`](#s3), [`sql`](#sql), [`surrealdb`](#surrealdb)

### postgres

The old name of `sql` with `kind: postgres`. It goes on working.

It needs the library `psycopg[binary]` ([how to add a library](#how-to-add-a-library)). It reads `DATABASE_URL` from the environment. In place of `DATABASE_URL` you can set `PGHOST`, `PGUSER`, `PGPASSWORD` and `PGDATABASE`. Only `cof` runs it: electricity doesn't have it yet. [Its own page](plugins/postgres.md) has more.

| `mode` | What it does |
| --- | --- |
| `query` | Runs a statement, and gives its rows. |
| `execute` | Runs a statement, and gives how many rows it changed. |
| `transaction` | Runs several statements. If one fails, none of them counts. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `execute` or `transaction`. |
| `sql` | text | `query`, `execute` | **an error** | One statement. A value stands in it as `%(name)s`, and comes from `params`. |
| `params` | mapping | `query`, `execute` | none | The values for the statement, by name. The database never takes them for SQL. |
| `statements` | list of mappings | `transaction` | **an error** | The statements, each with its `sql` and its `params`. |
| `read_only` | true or false | all | `false` | The step can then change nothing: the database refuses it, and a statement has to begin with a word that asks, such as SELECT. |

```yaml
- type: tool
  name: late_orders
  provider: postgres
  params:
    sql: "SELECT id, due FROM orders WHERE due < %(day)s"
    params: {day: "2026-05-01"}
    read_only: true
```

### s3

Lists, gets and puts objects in S3.

It needs the library `boto3` ([how to add a library](#how-to-add-a-library)). It logs in as the `aws` command does: with `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, or with your AWS profile. Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `list` | Gives the names and sizes of what is in a bucket, 1000 at most. |
| `get` | Gives the text of an object, or saves it as a file. |
| `put` | Stores a text or a file. |
| `delete` | Deletes an object. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `list` | What to do. One of `list`, `get`, `put` or `delete`. |
| `bucket` | text | all | **an error** | Which bucket. |
| `key` | text | `get`, `put`, `delete` | **an error** | The name of the object, such as `reports/may.pdf`. |
| `prefix` | text | `list` | all of them | Only objects whose name starts like this. |
| `content` | text | `put` | see below | The text to store. |
| `path` | text | `get`, `put` | with `get`, the object is the `value` | The path of the file to store, or, with `get`, to save the object at. With `get`, a document from a library, and a plan that a model makes during a run, can't save a file. |
| `content_type` | text | `put` | S3's own choice | What kind of object it is, such as `text/html`. |
| `region` | text | all | the one in your AWS settings | The AWS region of the bucket, such as `eu-central-1`. |

In `put`, exactly one of `content` or `path` has to be there.

```yaml
- type: tool
  name: store
  provider: s3
  params:
    mode: put
    bucket: my-reports
    key: may.txt
    content: "{{{prime.report.value}}}"
```

### sql

Runs SQL on a database.

`postgres` needs `psycopg[binary]`, `duckdb` needs `duckdb`, `mysql` needs `mysql-connector-python`, `mssql` needs `mssql-python` and `clickhouse` needs `clickhouse-connect` ([how to add a library](#how-to-add-a-library)). It reads `DATABASE_URL`, `MYSQL_URL`, `MSSQL_URL` and `CLICKHOUSE_URL` from the environment. `sqlite` needs nothing at all. Each other kind needs a driver of its own, and `cof check` has the command for just that one. A server also needs its address in the environment. Only `cof` runs it: electricity doesn't have it yet. [Its own page](plugins/sql.md) has more.

| `mode` | What it does |
| --- | --- |
| `query` | Runs a statement, and gives its rows. |
| `execute` | Runs a statement, and gives how many rows it changed. |
| `transaction` | Runs several statements. If one fails, none of them counts. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `execute` or `transaction`. |
| `kind` | text | all | **an error** | Which database it is. One of `postgres`, `sqlite`, `duckdb`, `mysql`, `mssql` or `clickhouse`. |
| `sql` | text | `query`, `execute` | **an error** | One statement. A value stands in it as `%(name)s`, without quotes, and comes from `params`. |
| `params` | mapping | `query`, `execute` | none | The values for the statement, by name. The database never takes them for SQL. |
| `statements` | list of mappings | `transaction` | **an error** | The statements, each with its `sql` and its `params`. |
| `path` | text | all | **an error** with `kind: sqlite` | The file of the database. `execute` and `transaction` make one that isn't there. Only when `kind` is `sqlite` or `duckdb`. |
| `url` | mapping | all | the usual variable | Another environment variable with the address, for a second database: `{env: SHOP_DB}`. Never the address itself, as it has a password in it. Write the name out: a template, a `{from: ...}` and `params_json` can't set it. Only when `kind` is `postgres`, `mysql`, `mssql` or `clickhouse`. A document from a library, and a plan that a model makes during a run, can't set it. |
| `read_only` | true or false | all | `false` | The step can then change nothing: the database refuses it, and a statement has to begin with a word that asks, such as SELECT. |

`kind: mssql` has no `read_only`, as SQL Server has nothing that makes sure of it. Leave it out, and use a login that may only read (its role is db_datareader).

`kind: clickhouse` has no `mode: transaction`, as ClickHouse has no transactions. Use a step with `mode: execute` for each statement.

```yaml
- type: tool
  name: late_orders
  provider: sql
  params:
    kind: sqlite
    path: shop.db
    sql: "SELECT id, due FROM orders WHERE due < %(day)s"
    params: {day: "2026-05-01"}
    read_only: true
```

### surrealdb

Queries SurrealDB.

It needs the library `surrealdb` ([how to add a library](#how-to-add-a-library)). It reads `SURREAL_USER` and `SURREAL_PASS` from the environment. In place of the two you can set `SURREAL_TOKEN`. Only `cof` runs it: electricity doesn't have it yet. [Its own page](plugins/surrealdb.md) has more.

| `mode` | What it does |
| --- | --- |
| `query` | Runs statements in SurrealQL. |
| `select` | Gives a table, one record, or a range of records. |
| `create` | Adds a record to a table. |
| `upsert` | Writes a record, whether it is there or not. |
| `delete` | Deletes a record, or a range of records. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `select`, `create`, `upsert` or `delete`. |
| `query` | text | `query` | **an error** | The statements, in SurrealQL. |
| `params` | mapping | `query` | none | The values for the variables in the statements (`$name`). |
| `target` | text | `select`, `create`, `upsert`, `delete` | see below | What to work on: a table (`person`), a record (`person:ann`), or a range (`person:1..10`). |
| `table` | text | `select`, `create` | see below | The table. Another name for `target`. |
| `record` | text | `select`, `upsert`, `delete` | see below | The record. Another name for `target`. |
| `data` | mapping | `create`, `upsert` | **an error** | What to write in the record. |
| `namespace` | text | all | the one in your config; without one, it is needed | Which namespace. |
| `database` | text | all | the one in your config; without one, it is needed | Which database. |

In `select`, `target`, `record` or `table` has to be there. They are names for the same thing, and the first one that is there counts.

In `create`, `table` or `target` has to be there. They are names for the same thing, and the first one that is there counts.

In `upsert` and `delete`, `record` or `target` has to be there. They are names for the same thing, and the first one that is there counts.

```yaml
- type: tool
  name: adults
  provider: surrealdb
  params:
    query: "SELECT name FROM person WHERE age >= $age"
    params: {age: 18}
    namespace: my_app
    database: my_app
```

## Pictures, sound and documents

[`comfyui`](#comfyui), [`exiftool`](#exiftool), [`ffmpeg`](#ffmpeg), [`html_extract`](#html_extract), [`imagemagick`](#imagemagick), [`mediainfo`](#mediainfo), [`ocr`](#ocr), [`pandoc`](#pandoc), [`pdf_extract`](#pdf_extract), [`pdf_render`](#pdf_render), [`xml`](#xml)

### comfyui

Makes a picture with ComfyUI.

It runs the program `curl`, which has to be on your computer. ComfyUI has to be running, with at least one checkpoint. Only `cof` runs it: electricity doesn't have it yet. [Its own page](plugins/comfyui.md) has more.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `prompt` | text | **an error** | What the picture shows. It can also stand beside `params`, as the step's own `prompt`. |
| `model` | text | the one in your config; without one, it is needed | Which checkpoint to use, by the name of its file. It can also stand beside `params`, as the step's own `model`. |
| `negative_prompt` | text | an empty text | What the picture should not show. |
| `width` | whole number | `512` | How wide, in pixels. With a `reference_image` the picture is as large as that one. |
| `height` | whole number | `512` | How high, in pixels. |
| `steps` | whole number | `20` | How many times to work on the picture. More take longer. |
| `cfg` | number | `7.0` | How closely to follow the prompt. |
| `sampler_name` | text | `euler` | ComfyUI's name for the way to work on the picture. |
| `scheduler` | text | `normal` | ComfyUI's name for how much to change in each step. |
| `seed` | whole number | a different one each time | The same number gives the same picture again. |
| `reference_image` | text | starts from nothing | The path of a picture to start from. |
| `denoise` | number | 1.0, or 0.8 with a `reference_image` | How much to change the `reference_image`: from 0, not at all, to 1, everything. |
| `workflow` | mapping | one that fits the parameters above | A whole ComfyUI workflow of your own, as its API takes it. It is used as it is: `model`, `width` and the others then do nothing. |
| `image_output` | text | the one in your config, else `path` | What to give: `path` saves the picture and gives its path, `base64` gives the picture itself as text, `url` gives its address on your ComfyUI. One of `path`, `base64` or `url`. A document from a library, and a plan that a model makes during a run, can't save the picture. A document from a library has to say `base64`; a plan can also say `url`. |
| `image_dir` | text | the one in your config, else `./output/images` | The folder to save the picture in, somewhere in the working folder. A document from a library, and a plan that a model makes during a run, can't set it. |

```yaml
- type: tool
  name: apple
  provider: comfyui
  params:
    prompt: "a red apple on a wooden table, photorealistic"
    model: flux1-schnell-fp8.safetensors
    steps: 4
```

### exiftool

Reads and writes metadata of media files.

It runs the program `exiftool`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `exiftool`: options, and the files. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: photo_data
  provider: exiftool
  params:
    args: ["-json", "photo.jpg"]
    parse: json
```

### ffmpeg

Converts video and audio.

It runs the program `ffmpeg`, which has to be on your computer. Both `cof` and electricity run it. [Its own page](plugins/ffmpeg.md) has more.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `input` | text | **an error** | The path of the file to convert. |
| `output` | text | **an error** | The path of the new file. Its ending says what kind. One that is there is replaced. |
| `flags` | text or list of texts | an empty text | Options for the new file, as on the command line of `ffmpeg`, such as `-vn -b:a 192k`. In a list, each entry is one word. Beside `filter_complex` or `vf_drawtext` they can't have a filter of their own, such as `-vf`. |
| `extra_inputs` | list of texts or text | none | The paths of more files to use, for instance a sound track. A text is one path. |
| `filter_complex` | text | nothing | A filter graph, in ffmpeg's own language. |
| `vf_drawtext` | mapping | nothing | Writes a text on the video. `text` is what to write; `x`, `y`, `fontsize`, `fontcolor`, `fontfile` and the others are named as in ffmpeg's `drawtext`. |
| `map` | text | ffmpeg's own choice | Which picture or sound goes into the new file, such as `0:v`. |

Only the first one of `filter_complex` and `vf_drawtext` that is there counts.

```yaml
- type: tool
  name: only_the_sound
  provider: ffmpeg
  params:
    input: film.mp4
    output: film.mp3
    flags: "-vn -b:a 192k"
```

### html_extract

Picks parts out of HTML.

It needs the libraries `beautifulsoup4` and `lxml` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `text` | Gives the text of each part. |
| `html` | Gives the HTML inside of each part. |
| `attr` | Gives one attribute of each part, such as the address of a link. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `text` | What to do. One of `text`, `html` or `attr`. |
| `input` | text | all | **an error** | The HTML, or the path of a file (see `from_path`). |
| `selector` | text | all | **an error** | Which parts, as a CSS selector: `article h1` is each heading in an article. |
| `attribute` | text | `attr` | **an error** | Which attribute, such as `href`. |
| `from_path` | true or false | all | `false` | `input` is the path of a file to read. |
| `limit` | whole number | all | all of them | How many parts to give at most. |

```yaml
- type: tool
  name: links
  provider: html_extract
  params:
    input: '<a href="/about">About</a>'
    selector: a
    mode: attr
    attribute: href
```

### imagemagick

Edits pictures, and makes one of a PDF's page.

It runs `magick` or `convert`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `magick`, or after `convert` with ImageMagick 6: the picture, what to do with it, and the new file. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: half_size
  provider: imagemagick
  params:
    args: ["photo.png", "-resize", "50%", "small.png"]
```

### mediainfo

Describes a media file.

It runs the program `mediainfo`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `mediainfo`: options, and the file. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: about_the_film
  provider: mediainfo
  params:
    args: ["--Output=JSON", "film.mp4"]
    parse: json
```

### ocr

Reads the text in a picture.

It runs the program `tesseract`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `tesseract`: the picture, `-` to get the text back, then options such as `-l eng` for the language. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: text_of_the_scan
  provider: ocr
  params:
    args: ["scan.png", "-", "-l", "eng"]
```

### pandoc

Converts documents.

It runs the program `pandoc`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `pandoc`: options, and the files. Without a file it reads `stdin`. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: as_html
  provider: pandoc
  params:
    args: ["--from", "markdown", "--to", "html"]
    stdin: "# Hello"
```

### pdf_extract

Reads the text of a PDF.

It needs the library `pdfplumber` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `text` | Gives the whole text. |
| `per_page` | Gives a list with the text of each page. |
| `tables` | Gives the tables on each page. |

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `mode` | text | `text` | What to do. One of `text`, `per_page` or `tables`. |
| `path` | text | **an error** | The path of the PDF. |
| `pages` | list of whole numbers | all of them | Which pages. The first one is 1. |

```yaml
- type: tool
  name: first_page
  provider: pdf_extract
  params:
    path: invoice.pdf
    pages: [1]
```

### pdf_render

Makes a PDF of HTML.

It runs `weasyprint` or `wkhtmltopdf`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `input` | text | **an error** | The HTML to make it from, or the path of a file (see `from_path`). |
| `output` | text | **an error** | The path of the new PDF. |
| `from_path` | true or false | `false` | `input` is the path of a file to read. |
| `base_url` | text | beside the HTML file | Where the pictures and styles are that the HTML names without an address. `wkhtmltopdf` doesn't use it. |

```yaml
- type: tool
  name: pdf
  provider: pdf_render
  params:
    input: "<h1>The weekly report</h1>"
    output: report.pdf
```

### xml

Reads and queries XML.

It needs the library `lxml` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `parse` | Gives the whole document as data: each element with its `tag`, `attrib`, `text` and `children`. |
| `xpath` | Gives the parts that an XPath expression finds. |
| `to_string` | Gives the document as text again. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `parse` | What to do. One of `parse`, `xpath` or `to_string`. |
| `input` | text | all | **an error** | The XML, or the path of a file (see `from_path`). |
| `from_path` | true or false | all | `false` | `input` is the path of a file to read. |
| `xpath` | text | `xpath` | **an error** | Which parts, such as `//item/title`. |
| `namespaces` | mapping | `xpath` | none | The namespaces that `xpath` uses: each prefix, and its address. |
| `pretty` | true or false | `to_string` | `false` | Puts each element on a line of its own. |

```yaml
- type: tool
  name: titles
  provider: xml
  params:
    mode: xpath
    input: "<list><item><title>One</title></item></list>"
    xpath: //item/title
```

## Meaning and decisions

[`embed`](#embed), [`rerank`](#rerank), [`systemone`](#systemone), [`vector_search`](#vector_search)

### embed

Turns text into vectors.

It needs the library `sentence-transformers` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `input` | text or list of texts | **an error** | The text, or several of them. The result is always a list with one vector for each. |
| `model` | text | `sentence-transformers/all-MiniLM-L6-v2` | Which model, by its name on Hugging Face. It is downloaded the first time. |
| `normalize` | true or false | `true` | Makes all vectors equally long, so that they can be compared. |
| `device` | text | the fastest that is there | Where to compute: `cpu`, `cuda` (a graphics card from NVIDIA) or `mps` (a Mac's). |

```yaml
- type: tool
  name: vectors
  provider: embed
  params:
    input: ["a cat on the sofa", "a dog in the garden"]
```

### rerank

Orders texts by how well they answer.

It needs the library `sentence-transformers` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `query` | text | **an error** | The question. |
| `candidates` | list of texts | **an error** | The texts to put in order. |
| `top_k` | whole number | all of them | How many to give at most, the best first. |
| `model` | text | `cross-encoder/ms-marco-MiniLM-L-6-v2` | Which model, by its name on Hugging Face. It is downloaded the first time. |
| `device` | text | the fastest that is there | Where to compute: `cpu`, `cuda` (a graphics card from NVIDIA) or `mps` (a Mac's). |

```yaml
- type: tool
  name: best
  provider: rerank
  params:
    query: "How do I reset my password?"
    candidates:
      - "Our offices are open from nine to five."
      - "Click on 'Forgot password' to get a new one."
    top_k: 1
```

### systemone

Makes a typed decision about a piece of state.

It needs a server that can do this, whose address is in your config as `runtime.plugins.systemone.base_url`. Both `cof` and electricity run it. [Its own page](plugins/systemone.md) has more.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `model` | text | **an error** | Which model. It can also stand beside `params`, as the step's own `model`. |
| `questions` | mapping | **an error** | What to decide. Each question has a name of its own, and a `type`: `noul` (yes, no, or not known), `choice` (one of several), or `score` (a level). It also has `instructions`, and `criteria` that say what each answer means. |
| `state` | anything | see below | What to decide about. |
| `state_file` | text | see below | The path of a file with what to decide about. A `.json` file is read as data. A document from a library can only read the files of its own project. One that isn't a file itself, such as a plan that a model makes during a run, can't use it. |
| `within` | text | **an error** with `state_file` | The full path of a folder that `state_file` has to be in. `params_json` can't set it. Only with `state_file`. For a document from a library, it has to be in the document's own project. |

Exactly one of `state` or `state_file` has to be there.

```yaml
- type: tool
  name: triage
  provider: systemone
  params:
    model: small
    state: "{{{prime.message.value}}}"
    questions:
      urgent:
        type: noul
        instructions: Does this need an answer today?
```

### vector_search

Searches by meaning.

It needs the library `chromadb` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| `mode` | What it does |
| --- | --- |
| `add` | Puts texts into a collection. |
| `query` | Gives the texts whose meaning is closest. |
| `delete` | Takes texts out of a collection. |
| `count` | Says how many texts there are. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `add`, `query`, `delete` or `count`. |
| `collection` | text | all | **an error** | The name of the collection. It is made when it isn't there. |
| `persist_path` | text | all | `./.chromadb` | The folder that the collections are kept in. |
| `documents` | list of texts | `add` | **an error** | The texts to add. |
| `ids` | list of texts | `add` | made up | A name for each of the `documents`, in the same order and as many. |
| `embeddings` | list | `add` | computed with a small model, which is downloaded the first time | The vector of each of the `documents`, for instance from `embed`. |
| `metadatas` | list of mappings | `add` | none | Facts about each of the `documents`, which `where` can then ask for. |
| `query_text` | text | `query` | see below | What to look for. |
| `query_embedding` | list of numbers | `query` | see below | What to look for, as a vector. |
| `top_k` | whole number | `query` | `5` | How many to give at most, the closest first. |
| `where` | mapping | `query`, `delete` | all of them | Only texts with these facts, such as `{year: 2026}`. |
| `ids_to_delete` | list of texts | `delete` | see below | The names of the texts to take out. |

In `query`, `query_text` or `query_embedding` has to be there. The first one that is there counts.

In `delete`, `ids_to_delete` or `where` has to be there, or both.

```yaml
- type: tool
  name: closest
  provider: vector_search
  params:
    mode: query
    collection: notes
    query_text: "how to reset a password"
    top_k: 3
```

## This computer and the network

[`dns`](#dns), [`env_vars`](#env_vars), [`gpg`](#gpg), [`ping`](#ping), [`port_check`](#port_check), [`process_list`](#process_list), [`system_info`](#system_info), [`traceroute`](#traceroute), [`whois`](#whois)

### dns

Looks up a name.

It needs the library `dnspython` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `domain` | text | **an error** | The name, such as `example.com`. One that isn't there gives an empty list. |
| `type` | text | `A` | What to ask for: `A` and `AAAA` are addresses, `MX` the mail servers, `TXT` notes, and there are `CNAME`, `NS`, `SOA`, `SRV`, `PTR` and `CAA`. |
| `nameservers` | list of texts | the ones your computer uses | Who to ask, by their addresses, such as `1.1.1.1`. |

```yaml
- type: tool
  name: mail_servers
  provider: dns
  params:
    domain: example.com
    type: MX
```

### env_vars

Reads environment variables.

Both `cof` and electricity run it.

| `mode` | What it does |
| --- | --- |
| `get` | Gives the value of one variable. |
| `list` | Gives all of them, by name. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `get` | What to do. One of `get` or `list`. |
| `name` | text | `get` | **an error** | Which variable. |
| `default` | anything | `get` | `null` | What to give when it isn't set. |
| `prefix` | text | `list` | all of them | Only variables whose name starts like this. |
| `include_secrets` | true or false | `list` | `false` | Shows the values of variables that look like a key or a password. Without it they are `***`. |

```yaml
- type: tool
  name: language
  provider: env_vars
  params:
    name: LANG
    default: en_US.UTF-8
```

### gpg

Encrypts, decrypts, signs and verifies.

It runs `gpg` or `gpg2`: the first one that is on your computer. Both `cof` and electricity run it.

| `mode` | What it does |
| --- | --- |
| `encrypt` | Encrypts something, so that only one person can read it. |
| `decrypt` | Makes it readable again. |
| `sign` | Signs something, so that others can tell that it is from you. |
| `verify` | Says whether a signature is right. |

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `encrypt` | What to do. One of `encrypt`, `decrypt`, `sign` or `verify`. |
| `input` | text | all | **an error** in `encrypt`, `decrypt` and `sign` | The text, or the path of a file (see `from_path`). With `verify`, what was signed; it can only be left out there when the file `signature` has that inside. An empty text has to be written: `input: ""`. |
| `from_path` | true or false | all | `false` | `input` is the path of a file, and so is `signature`. |
| `output` | text | `encrypt`, `decrypt`, `sign` | the result is the step's `value`; but with `from_path`, `encrypt` and `sign` write a new file beside `input`, and the `value` is its path. If a file with that name is there, the step fails | The file to write the result to. One that is there is replaced. The step's `value` is then its path. |
| `recipient` | text | `encrypt` | **an error** | Who can read it: the name, address or id of their key. |
| `signer` | text | `sign` | your default key | Whose key to sign with. |
| `armor` | true or false | `encrypt`, `sign` | `true` | Gives the result as text. Otherwise it is bytes, which only a file (`output`) can hold. |
| `detached` | true or false | `sign` | `false` | Gives only the signature, without what was signed. |
| `signature` | text | `verify` | **an error** | The signature, or the path of its file (see `from_path`). |
| `passphrase` | text | all | none | The password of the key, on one line. `gpg` reads it from a file that only your user can open, and that is removed afterwards. Don't give it with `cof run -e`: other users of the computer can see that. |

```yaml
- type: tool
  name: secret
  provider: gpg
  params:
    mode: encrypt
    recipient: ann@example.com
    input: "The code is 1234."
```

### ping

Checks whether a host answers.

It runs the program `ping`, which has to be on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `ping`: options, and the host. Say how many times (`-c 4`), or it never ends. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: is_it_there
  provider: ping
  params:
    args: ["-c", "4", "example.com"]
    allow_nonzero: true
```

### port_check

Checks whether a port is open.

Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `host` | text | **an error** | Which computer, by name or address. |
| `port` | whole number | **an error** | Which port, from 1 to 65535. |
| `timeout_ms` | milliseconds | `2000` | How long to wait for an answer. |

```yaml
- type: tool
  name: database_is_up
  provider: port_check
  params:
    host: localhost
    port: 5432
```

### process_list

Lists the running processes.

It needs the library `psutil` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `filter` | text | all of them | Only processes with this in their name. |
| `sort_by` | text | `pid` | What to put them in order by. One of `pid`, `cpu`, `memory` or `name`. |
| `limit` | whole number | all of them | How many to give at most. |

```yaml
- type: tool
  name: busiest
  provider: process_list
  params:
    sort_by: cpu
    limit: 5
```

### system_info

Describes the machine.

It needs the library `psutil` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `sections` | list of texts | `cpu`, `memory`, `disk`, `network`, `boot` and `load` | What to tell about. What kind of system it is, is always there. One of `cpu`, `memory`, `disk`, `network`, `boot` or `load`. |

```yaml
- type: tool
  name: machine
  provider: system_info
  params:
    sections: [memory, disk]
```

### traceroute

Shows the way to a host.

It runs `traceroute` or `tracert`: the first one that is on your computer. Both `cof` and electricity run it.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `args` | list of texts | **an error** | What comes after `traceroute`: options, and the host. |
| `cwd` | text | the working folder | The folder to run it in. |
| `stdin` | text | nothing | A text to give to the program, as `\|` does in a shell. |
| `parse` | text | `value` is the text | With `json`, what the program prints is read as JSON, and that is the step's `value`. |
| `allow_nonzero` | true or false | `false` | Goes on when the program ends with an error. `meta.exit_code` has its number. |

```yaml
- type: tool
  name: way
  provider: traceroute
  params:
    args: ["example.com"]
```

### whois

Looks up who owns a domain.

It needs the library `python-whois` ([how to add a library](#how-to-add-a-library)). Only `cof` runs it: electricity doesn't have it yet.

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `domain` | text | **an error** | The domain, such as `example.com`. |

```yaml
- type: tool
  name: owner
  provider: whois
  params:
    domain: example.com
```
