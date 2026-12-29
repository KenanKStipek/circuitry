# Binary tool plugins: `binary` and `env`

Every tool plugin that wraps a command-line binary — the 18
`GenericSubprocessTool`-based plugins (`awk`, `docker`, `exiftool`, `gh`,
`git`, `imagemagick`, `kubectl`, `linter`, `mediainfo`, `ocr`, `pandoc`,
`ping`, `pytest`, `ripgrep`, `sed`, `7z`, `traceroute`, `yt_dlp`) plus
`ffmpeg` — reads two optional settings from
`runtime.plugins.<name>` in your config file:

- `binary` — the executable to run, an absolute path (`~` is expanded).
  When set, it replaces the `PATH` search entirely.
- `env` — environment variables for the tool's process, merged over the
  inherited environment (it adds to and overrides, it never replaces).

Both belong in config: they are machine-specific (a locally built binary,
a thread-limit tuned for one box) and orchestration YAML stays portable
across machines. Neither can be set via `params` on the tool effect.
`electricity` runs all of these tools too, with the same settings.

```json
{
  "runtime": {
    "plugins": {
      "imagemagick": {
        "binary": "~/opt/imagemagick-omp/bin/magick",
        "env": {"MAGICK_THREAD_LIMIT": "4", "OMP_WAIT_POLICY": "passive"}
      }
    }
  }
}
```

## A secret in `env`

An `env` value can be a secret instead of a literal, `{secret: <name>}`
(optionally with `prefix:`, literal text put before it), resolved from
`runtime.secrets.<name>` when the tool runs, never earlier:

```json
{
  "runtime": {
    "secrets": {"gh": {"command": ["gh", "auth", "token"]}},
    "plugins": {
      "git": {"env": {"GH_TOKEN": {"secret": "gh"}}}
    }
  }
}
```

The process gets the value; anything it prints that contains it, on
`stdout`, `stderr` or in an error, is saved with the value replaced by
`[secret:gh]`, and the value never reaches saved state, events or logs.
See [Secrets](../orchestration-reference.md#secrets-in-http-headers-and-a-subprocess-tools-env)
for the three kinds of secret and the trust rule.

## Unset — behaviour is unchanged

Leaving `binary` unset means the same `PATH` search as always: the first
of a plugin's binary candidates found on `PATH` runs (`imagemagick` tries
`magick` then falls back to `convert`; `sed` tries `sed` then `gsed`;
`ffmpeg` looks for `ffmpeg`). Leaving `env` unset means the child process
inherits circuitry's own environment exactly as before — no new
variables are introduced.

## A configured `binary` that doesn't work fails clearly

If `binary` is a relative path, or points at a path that doesn't exist or
isn't executable, the tool effect fails with a message naming both the
setting and the path, e.g.:

```
imagemagick: configured runtime.plugins.imagemagick.binary='/opt/imagemagick-omp/bin/magick'
does not exist or is not executable (resolved: /opt/imagemagick-omp/bin/magick).
```

`cof check` / `cof doctor` (preflight) report the same condition ahead of
a run, the same way they report a missing `PATH` binary today.

## Run record

Each tool node's `meta.binary` records the resolved absolute path of the
executable that actually ran — the configured `binary` (after `~`
expansion) when set, otherwise whichever `PATH` candidate resolved. This
is what makes a run record self-documenting: which build of a binary
produced this result.

## Example: a faster local ImageMagick build

Homebrew's ImageMagick ships without OpenMP, so every operation runs on
one core. A locally built OpenMP-enabled binary of the same version
produces pixel-identical output, several times faster on large images,
provided its thread count is bounded (an unbounded thread pool spins many
idle OpenMP threads per process and can push a batch of concurrent runs
past their timeouts):

```json
{
  "runtime": {
    "plugins": {
      "imagemagick": {
        "binary": "~/opt/imagemagick-omp/bin/magick",
        "env": {"MAGICK_THREAD_LIMIT": "4", "OMP_WAIT_POLICY": "passive"}
      }
    }
  }
}
```

```yaml
- type: tool
  name: resize
  provider: imagemagick
  params:
    args: ["convert", "in.png", "-resize", "50%", "out.png"]
```

## Parsing JSON output: `parse: json`

`shell` and every `GenericSubprocessTool`-based plugin accept an optional
`parse: json` param. `value` is then the parsed JSON of stdout (an object,
array or scalar) instead of the text, so later effects read real types
(`state.prime.report.value.ok` is a boolean) without a following `json`
effect:

```yaml
- type: tool
  name: report
  provider: shell
  params: {command: mytool, args: [summary, --json], parse: json}
```

- The raw stdout is still recorded, on `meta.stdout`.
- Empty (or whitespace-only) stdout, and stdout that is not valid JSON,
  fail the effect. The message names the exit code and quotes the first
  200 characters of stdout; `meta.stdout`, `meta.stderr` and
  `meta.exit_code` still record the real values, also under
  `on_error: continue` — the same fields a successful run always records.
  (A non-zero exit without `allow_nonzero` fails before stdout is parsed:
  it records `meta.exit_code` and leaves the other two null.) Deeply
  nested stdout fails the same way, never as an uncaught recursion error.
- With `allow_nonzero: true`, a non-zero exit's stdout is parsed the same
  way and `meta.exit_code` keeps the code; if that stdout is not JSON the
  effect fails as above.
- `parse: ""` is the same as omitting it (off), so a template that
  renders empty doesn't fail. Any other value fails before the process
  runs.

## `max_output_mb`: how much a tool may print

Each of the two streams, `stdout` and `stderr`, may have 10 MB. A program
that prints more is stopped, and the step fails. `max_output_mb` changes that:
in the step's `params`, or in config for one tool or for all of them.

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

See [Output limit](../orchestration-reference.md#tool-output-limit) for the
whole rule, which `shell`, `gpg`, `diff_patch` and `pdf_render` follow too.

## Not covered

- **`shell`** cannot call a binary by absolute path (its allowlist works
  on bare command names, deliberately, for the security properties that
  gives); it does not read `binary` / `env`. It does take `parse: json`.
- **`gpg`**, **`diff_patch`**, **`pdf_render`**, **`web_search`**,
  **`weather`** are not `GenericSubprocessTool`-based and are out of
  scope for this page, except for `gpg`'s passphrase (below).

## The passphrase of a `gpg` step

`gpg` reads its `passphrase` from a file, never from an argument, since every
user of the computer can see the arguments of a process. While `gpg` runs, the
file is in a new temporary folder. Only your user can open the folder and the
file (modes `0700` and `0600`), and both are removed when `gpg` has ended: after
a success, a failure, a timeout or a cancelled run, and also when a second
Ctrl-C ends the run at once. The folder stays behind, in the computer's temporary
folder, if the run is itself killed (`kill -9`, a power cut), or if a program
that runs documents in its own process ends without waiting for them, such as
`cof mcp` after a SIGTERM.

- It needs GnuPG 2.1 or later.
- The passphrase must be a single line, without a null byte: `gpg` would read
  only the part before it. The step fails otherwise, and the error doesn't quote
  the passphrase. If it comes from a file, remove the line break at its end.
- Errors, `meta.stderr` and `meta.raw` show `***` in place of the passphrase and
  of the name of its file. A passphrase that came from an input is still in the
  saved `input`.
- Don't give it with `cof run -e`: it is then an argument of `cof` itself, which
  other users can see while the run goes on. Put it in a JSON file that only you
  can read, and give that with `--state`.
