# oscilloscope

`osi` (oscilloscope) launches a Circuitry orchestration on either engine —
`cof` (this repository's Python reference implementation) or `electricity`
(the Rust runner in `../electricity`) — and shows it running: every effect's
status against the document's plan, plus a readable log of what is
processing. A terminal UI comes first; a GUI can reuse the same core later.

```
CYBERDINER_TOKEN=... osi do-thing.yml config.json
```

**This is a preview.** `osi <orchestration>` launches and supervises `cof`
or `electricity` and exits with the engine's own exit code; `osi watch
<dir>` attaches to a run `osi` didn't start. Both launch forms show the
same terminal UI below. electricity's own run path, `--events` and
`--live-state` give `--engine electricity` the same live view `cof` does
for the content it runs — see [`electricity/README.md`](../electricity/README.md)'s
preview section for exactly what runs today. Anything it doesn't support yet is
refused up front, with a message naming the preview marker, before any
state is written. See [`DESIGN.md`](DESIGN.md) §4.2.

Each [release](https://github.com/KenanKStipek/circuitry/releases) has `osi`
as a single binary for macOS (Apple silicon) and Linux (x86_64 and arm64);
[Build and test](#build-and-test) says how to build it.

```
osi do-thing.yml config.json
osi do-thing.yml -e key=value --engine cof --out-dir ./run
osi do-thing.yml --label "ticket 42"
osi do-thing.yml --config config.json --profile large --state inputs.json
osi watch ./run
osi watch ./run --plan do-thing.yml --config config.json -e key=value
```

`--config` (or the second argument), `--profile` and `--state` are the engine's
own options, passed on to it. `--profile large` is `profiles/large.yml`, beside
the document or in the folder osi was started in. electricity takes only the path of
a profile, so osi looks the name up for it, in the same places as `cof`; there, a
path works too. The plan is compiled with the inputs of both files.

`--label TEXT` passes literal text through to whichever engine
runs the document, overriding its own `name:` template; `osi watch` has no
`--label` of its own, since it never launches anything. Wherever osi shows a
run's own generated name (`amber-falcon`) -- the header, Runs,
`--log` and the exit summary -- a labelled run shows its label
instead, cleaned the same way both engines already clean it before writing
it (whitespace runs collapsed to one space, control characters and escape
sequences dropped, trimmed and cut to 64 characters), since a file osi reads
back can be written by anything. Two runs on the same screen sharing a
label each add their own generated name (`ticket 42 · amber-falcon`), the
same way two unlabelled runs already add their own run id's first four hex
digits; in Runs' RUN column a label is cut to 32 display cells, never a byte or character
count, so CJK or emoji text is cut exactly where it stops fitting -- the
header alone shows a label in full, cut only once the header itself is too
narrow for it. An engine too old to have `--label` at all never gets it
passed (the same `--help` probe that already detects `--events`/
`--live-state` support), but osi still shows it everywhere above --
just from the flag given on this command line, never from the engine's
own `run_start`/state, which such an engine never writes it into.

- With no `config.json`, `cof` resolves its own config layers (global,
  project, environment) exactly as `cof run` would. The plan osi compiles
  from the document uses the same `config.json`/`-e` pair passed on the
  command line (`electricity::check_options`, the exact options a real
  `electricity <config> <doc> -e k=v...` run would check it against). With
  no `config.json` given here either, osi mirrors `cof`'s own
  discovery for the plan too: `CIRCUITRY_CONFIG`, if set, replaces
  discovery entirely (the same precedence `cof run` itself uses);
  otherwise the global config (`~/.config/circuitry/config.json`) and a
  *trusted* project `circuitry.config.json`/`config.json` found in osi's
  own working directory are deep-merged the same way `cof run` layers
  them (`cof trust` still governs whether a discovered project config
  applies at all), so a document whose plan depends on a
  `group:`/`concurrency_groups` defined only there still compiles a plan.
  `CIRCUITRY_*` per-setting environment overlays
  (`CIRCUITRY_MODEL`, `CIRCUITRY_ADAPTER`, ...) still apply on top once
  there's a file for them to layer onto, the same as `cof run`. An
  explicit `config.json` given here already wins over all of the above,
  same as `cof run` itself. `osi watch --plan do-thing.yml` takes its own
  `--config`/`-e` for the same reason, independent of whatever the
  watched run itself was started with, and gets the same discovery with
  neither.
- `--engine electricity` still needs a config on this command line: osi doesn't
  use the config discovery of `electricity run` yet -- see
  [`electricity/README.md`](../electricity/README.md).
  For a document outside electricity's current scope, it shows electricity's
  own preview-marker refusal and exit code, the same way osi shows any other
  pre-execution failure.
- Run files (`state.live.json`, `state.json`, `events.jsonl`, `stdout.txt`,
  `stderr.txt`) go to a fresh temporary directory by default, printed when
  the run ends; `--out-dir DIR` keeps them in a chosen directory instead —
  the same layout `osi watch` reads. A copy of the document goes there, too
  (`document.yml`, [what it is for](#when-the-document-has-changed)), unless
  a file of that name is there already.
- `cof run --events` is detected from `cof run --help`, and
  electricity's own `--events`/`--live-state` the same way from
  `electricity --help`; without them `osi` falls back to `--live-state`/
  `--out` alone, state-only (DESIGN.md §2's "From state alone" rules).
- `osi watch <dir>` on a run with no `--events` stream has no engine pid to
  check and no way to tell a genuinely aborted run (a second signal,
  `SIGKILL`, a crash) from one that's simply still going quietly: neither
  ever writes a final snapshot. `osi watch` warns once on stderr when this
  is the case, and otherwise just keeps waiting — there is no staleness
  timeout, since a quiet run can stay quiet for a long time. Ctrl-C always
  stops the watch.
- A document that fails to compile (or an engine whose compiler is still a
  stub) falls back to a plan-free run: rows come only from what's observed.
- `osi watch <dir>` without `--plan` detects an `if`/loop container from
  the freshest state it has for that path (`meta.mode` for an `if`,
  `meta.flow` for a dynamic) before printing an event line for it, even
  within the very same poll tick its own state first appears in -- the
  case that matters when `watch` attaches to a run already under way or
  already finished. A container whose own `start` event is tailed in a
  *live* run before its state has been written even once yet (no entry
  for that path at all, same tick or earlier) still can't be told from a
  leaf, so it can briefly print its own `▶`/`✓` the way a live `osi <doc>`
  run of the same document never does (it already has a compiled plan
  from the start). Pass `--plan do-thing.yml` to `osi watch` for the same
  output a live run gives.
- The first Ctrl-C forwards `SIGINT` to the engine's process group and logs
  a cancelling notice; a second forwards it again; still running 10s later,
  `osi` sends `SIGKILL`. `SIGTERM`/`SIGHUP` are forwarded the same way. `osi`
  always exits with the engine's own exit code, and never leaves it running
  after `osi` itself exits cleanly — including on a panic. The one exception
  is `osi` itself being `SIGKILL`ed: nothing can run its own cleanup code
  after that, so the engine (in its own process group) keeps running.

## Run history

`osi` keeps a short record of each finished run, per document: how long
each step took, its tokens and cost, and how the run ended. From these
records it works out what is usual for each step (p50/p90) and, once
there are three successful runs of a document, an ETA: now, plus the
usual time of what is left. It is the same on every screen and in
`--glance`. A step that seldom has anything to do is named after it, with
the runs in which it did: `ETA 17:49:29, +17s if fix runs (4 of 10)`.

- **Where:** `$XDG_STATE_HOME/circuitry/osi/history/` --
  `~/.local/state/circuitry/osi/history/` by default, on macOS as well as
  Linux. One JSONL file per document, named by the SHA-256 of its own
  absolute path. `OSI_HISTORY_DIR=<dir>` puts it somewhere else.
- **What's in a record:** the document's path and content hash, the
  config path as given on the command line (if any) and the run's own
  run directory, the engine, when it started and ended, how it ended, its
  wall time without the time in which it only waited for you, tokens and cost, and the same figures per step, keyed by its
  own path (a loop's passes written `iter_*`). A step a plan doesn't know
  by name (a generated `dynamic` child, a `use: inline:` child's own
  made-up names) is never recorded by name -- it's folded into one
  `(other)` entry. The config path and run directory are both optional
  (a record written before they existed reads neither). **Never
  recorded:** values, prompts, rendered params or commands, tool
  targets, error text, stdout/stderr, report messages or data, model
  replies, transcript content, the environment, or a config's own
  contents.
- **Limits:** at most 50 runs per document (the file is compacted once it
  reaches 100 lines) and 500 steps per run; at most 500 documents and 64
  MiB in total, oldest-written evicted first. Files that osi hasn't written
  don't count, and stay.
- **Turning it off:** `--no-history` (on `osi <doc>` and `osi watch`) or
  `OSI_HISTORY=off` turns history off completely -- nothing is read or
  written, and no directory is created.
- **Deleting it:** `rm -rf ~/.local/state/circuitry/osi/history` removes
  every document's history. In a folder of your own (`OSI_HISTORY_DIR`),
  delete the files whose names are 64 hex digits and `.jsonl`. There is no
  `osi history` command.
- `osi watch` keys history by the watched run's own absolute
  `runtime.last_run.orchestration_path`, else by `--plan`'s own document,
  else history is off for that watch (one line on stderr says so). It
  writes only once the watched run has really ended -- detaching (`q`,
  Ctrl-C) from one still running writes nothing, and
  `osi watch --glance --once` only ever reads.

## The run registry

While a run (or an `osi watch`) is going, `osi` keeps one small file for it
so another `osi` process -- or a script -- can find it.

- **Where:** `$XDG_RUNTIME_DIR/circuitry/osi/runs/`, else
  `$XDG_STATE_HOME/circuitry/osi/runs/`, else
  `~/.local/state/circuitry/osi/runs/` (macOS has no `XDG_RUNTIME_DIR`, so
  this is the common case there). `OSI_RUNS_DIR=<dir>` puts it somewhere
  else. One `0600` JSON file per run, in a `0700` directory, named by the
  run's own `run_id`.
- **What's in an entry:** the document and config paths (both absolute),
  the engine, the engine's own pid, the launcher (`"osi <version>"` or
  `"osi <version> watch"`), the run directory, the events and live-state
  paths, and when the run started.
- Written once the run has actually started (its own `run_start`), not at
  the moment `osi` itself launches it. When the run ends, its entry gets
  the end time and the outcome and stays until the run is dismissed on
  Runs (below). It is removed when `osi` detaches from a run that is still
  going. An entry without an end whose pid is no longer a live
  `cof`/`electricity` process gets the end its events file records, or is
  deleted when there is none, the next time anything reads the registry.
- **Bare `osi`, no document:** without a TTY, or with `--log`, `osi`
  finds the orchestrations already running on this machine -- the
  registry, a `ps` scan for `cof run`/`electricity` processes, and any
  `state.live.json` in the current directory or one level of
  subdirectories -- and prints one plain line per run (document, name,
  config, engine, pid, run directory; for a run that waits for an answer also
  `waits`, or `paused` if it isn't there any more, and the command that answers it), then exits 0. On a TTY with no `--log`, it
  opens Runs instead (below).
- **`OSI_PROCESS_SCAN=0`:** list only the registry, skipping the `ps`
  scan and the current-directory source entirely -- for tests and a
  shared machine where the scan would otherwise find orchestrations this
  `osi` never launched or watched.

## Runs

Bare `osi`, on a TTY with no `--log` and no document, opens Runs: every run
osi knows of on one screen, also when only one is going or none is.

- **Three groups:** the running runs, first started first, behind those that
  [wait for you](#when-a-run-waits-for-you); the finished
  ones, latest end first, which stay until dismissed, also when `osi` is
  closed and opened again; and the earlier ones from the run history,
  latest end first. The earlier runs are listed from 150 columns up, or at
  any width when there is nothing else to list.
- **A run's row:** its name, document, time, tokens, difference from usual,
  cost, effects done of all, and when it ends or how it ended. The name is
  the run's label; a run without one has its document's file name and its
  generated name (`change · misty-spruce`), and runs that share a label
  each add their generated name. The effects are those of
  `runtime.last_run.totals.effects_run`, here and on the other screens: the
  document itself is one, which `cof run` leaves out of its `Totals:`.
- **Under a running run:** its phases, then a row per running lane with the
  call running longest. At 150 columns and up the phases are the Flow's
  track, and a single running run opens to its calls.
- **Under a finished run:** a glyph per phase, the step that failed, and
  the run's last report.
- **With no runs at all:** where osi looked and three ways to start one.

Keys: `↑↓`/`j k`/`Home End`/`g G` select a run, `enter` opens it on its
Flow, read-only like `osi watch <run_dir>`, and `esc` comes back. `a` answers
what the selected run asks ([how](#answer-with-a)). On a run that is
[paused](#a-run-that-isnt-there-any-more), `x` asks whether to forget it; else it
dismisses the selected finished run and `X` all of them; a dismissed run is
an earlier one from then on. `t` shows the runs on one clock and `t` again
the blocks. `T` cycles the colour theme, `?` shows Runs' Help, with the symbols of the blocks or of the clock. `q` quits at once: the runs go on. A
Ctrl-C quits with exit 130, a forwarded SIGTERM/SIGHUP with 143/129.

## The runs on one clock

`t` on Runs shows the running and the finished runs against one axis of
clock time, from the first start to the last ETA:

- **A row per run** with its phases: `├ build ──┤` has run,
  `├╌ check ╌┤` is ahead at its usual time. `┃` is now, through every
  run. A phase that ran in fewer than half of the last runs is only named
  (`+17s if fix runs (4 of 10)`). At the end of the row stands when the
  run will end, or how it ended.
- **Under each run** its input per minute, `█` new and `░` read again from
  the cache, every run on the same scale; **at the bottom** the input of
  all runs together, with its peak.

`←→` scroll and `+/-` zoom, `-` back to the whole axis. `enter`, `x`, `X`
and `T` do what they do on the blocks. On a smaller terminal the chart at
the bottom gives way first, then each run's input, and last whole runs
into `+ N more`; the selected run stays in view.

## When a run waits for you

A step of the tool [`ask`](../docs/plugins/ask.md) waits for a person's answer. Its sign
is `?`, in the colour of decisions and loops, and the same is true of what is around it, as
long as nothing else in there runs. A run in which only a question is open is
`? Waits for You`, with how long it has waited; while other branches work it is still
`● Running`, and the question is shown all the same.

- **Runs** has every run on this computer that waits on top, whoever started it: with the
  step, the question, its first options and, where there is room, the command that answers it. The
  first line of the screen counts them. A run that was started without `--live-state` and `--events` is there as
  well, with what is known about it; there is nothing to open, and `enter` says so. You can
  answer it all the same.
- **In a run,** the status line of every screen has the oldest open question and, where there is
  room, the command (`? ship › open_pr asks · 3m12s ago · cof answer 1a2b3c4d`), and the step's pane has the
  options. While osi follows, it selects the step that asks, on every screen and before anything
  that works: with several open, the one that has waited longest. What you select yourself stays.
  Once there is an answer, the pane says where it came from and after how long:
  `with cof answer after 3m12s`.
- **When a model wrote the question,** osi says so and names the document.
- **The terminal's bell** rings once for each question that comes while osi is open.
- **Without the UI,** `--log` has the line `? prime.approve asks: Publish this?` with the
  command, `--glance` reads `waits 3m12s` with it, and bare `osi` in a script puts `waits` and
  the command at the end of the run's line. What was answered is never in the log.

### Answer with `a`

`a` opens the form of the question over any screen: on Runs that of the selected run, else that
of the run on the screen. It is [the same form](../docs/plugins/ask.md#when-the-run-waits-for-you)
as in the terminal of the run, and its last line says which keys work. While it is open, every key
is for the form, so `q`, `?` and the digits are text there. What you paste comes as one text, and
`ctrl+g` opens the text of a field with several lines in your editor (`VISUAL` or `EDITOR`).

- **`esc`** puts the question off. What you have filled in is there again with the next `a`, as
  long as osi is open. A countdown stands still while you type, and goes on after `esc`.
- **With several open questions** the frame says which one it is (`1 of 2`). After an answer the
  next one opens. With `esc` and `a` you also get to the next without an answer.
- **If the run doesn't take the answer,** the form stays, with the reason. If somebody answers
  somewhere else first, it closes, and the status line says where.
- **If the run hasn't looked at the answer after ten seconds,** because it is paused, for example,
  the form closes, and the status line says so. The run looks at it once it goes on. If it refuses it
  then, the question stays open, and what you have filled in is there again with `a`. As long as an
  answer waits like this, no other one is sent.
- **Ctrl-C** does what it does without the form: it stops a run that osi has started, and else it
  leaves osi. The last line of the form says which.

You can also answer in the terminal of the run, with `cof answer` or in Circuitry Studio. The
first answer counts. osi keeps nothing of what you type, neither in its log nor in its history;
the answer that you send is saved with the run.

### A run that isn't there any more

If the computer restarts while a question is open, or the engine is killed, the run is
[paused](../docs/plugins/ask.md#after-a-restart), not over. On Runs it stands with those that
wait, as `? paused, not running`, with how long ago it asked. `osi watch <run_dir>` says
`? Paused, Not Running` instead of `✗ Aborted`, `--log` ends with
`■ run paused, not running  ·  cof answer 1a2b3c4d`, and `--glance` says `paused, not running`. What
was cut off beside the question is shown as still to come: it begins again.

- **`a` opens the form, and your answer starts the run again,** with the engine that it had, or with
  `cof` if electricity isn't installed. osi then shows its Flow. From then on the run is osi's own,
  as after `osi <document>`: `q` asks whether to cancel it, and Ctrl-C stops it. The last line of the
  form says so before you answer. Until then osi starts nothing: looking at the list or at the form
  doesn't let a run go on.
- **If it can't go on,** because its document has changed or has gone, a variable with a key isn't set
  any more, or no engine for it is on the `PATH`, Runs lists it as `can't go on`, the status line says why, and `a` opens no form. If the document
  has changed, the line has the command that goes on all the same, as long as the whole command fits:
  `can't go on: release.yml has changed. All the same: cof run --resume 1a2b3c4d --force`. The run's own
  pane has it from 80 columns on, at `Note`: `g` on the Tape selects it, and on 80 columns, where the Tape has
  no pane, `2` then shows it on the Flow. The middle of a long name or path is cut, `~/Projects/⋯/site`.
  `cof answer` without an argument lists the whole path, and the command as well.
- **If it was in a document that it uses, and that one has changed,** the line of its question says
  `part.yml has changed and begins again`: that document asks its questions again.
- **If it doesn't start,** the status line says why, and your answer stays. `a` (`Go On`) tries again
  and doesn't ask again.
- **If somebody else was faster,** osi says so, and Runs selects the run that has gone on with it. Only
  one goes on with a run.
- **The two know each other.** `osi watch` of the earlier run says `Went On in amber-falcon`, the
  name of the run that has gone on with it, and the pane of the new one's start has the earlier
  one's name at `Goes On With`.
- **`x` on Runs forgets it,** once you have confirmed that with `y`: its questions, their answers and
  what it has done go. What its `finally:` would do isn't done then.

**Waiting isn't work.** The time in which a question was open and nothing else ran isn't in the
run's time, nor in that of its phases and steps, and not in what is usual. While a question is open, there is
no ETA. The Flow's timeline and the Signal's chart show the run's own time: a `?` stands where
it waited, and beside it is how long. The clock of Runs is the time of day, so there the wait is
a dotted line.

osi finds the questions in the folder of [`cof answer`](../docs/plugins/ask.md#who-can-answer),
and puts yours there. If others can open that folder, Runs says which `chmod` helps.

## When the document has changed

A document can be edited while a run of it goes on, or before you look at an earlier run. The run
is still one of the text that it began with. Its state has a hash of that text, together with the
files that hold its prompts, and `osi` compares it with what is there now: when it opens a run,
and every two seconds while the run is on the screen.

- **If it is another text,** `osi` doesn't draw its steps. The Flow, the Tape and the Store have
  what the run has done and is doing; what it would do next isn't known any more. The status line
  says `release.yml has changed since this run began`, and so does the run's own pane (`g` on the
  Tape) under `Note`.
- **If the text of the run is at hand,** the steps to come stay. That is so if the document changes
  while `osi` shows the run, and also later if there is a copy in the run's folder. `osi` leaves one
  there for each run that it starts, as Circuitry Studio does. The status line then says once that
  the document has changed. The copy is of the document alone: if a file with one of its prompts has
  changed, `osi` names the document, and a run opened after that has no steps to come.
- **A document that a `use` step ran** is compared as soon as the step has begun. If only that one
  has changed, only its steps are left out, and the sentence names it. They are back when its text is.
  If it was used inside another `use` step that has ended, the state may not have its hash any more:
  `osi` still knows if it was showing the run before that, and otherwise says nothing.
- **`osi watch --plan`** compares the document that you name, so an older version that you have saved
  works if it is the text that ran. If you name a document that the run was never one of, `osi` says
  `other.yml isn't the text that this run began with`.

A run whose state has no hash, from an engine of long ago, is drawn with the document as it is.

## The terminal UI

On a TTY, `osi <doc>` and `osi watch <dir>` show the interactive terminal UI
(DESIGN.md §6.3) instead of the plain-text stream. `--log`, or any non-TTY
stdout (a pipe, a file, `CI` set), keeps the plain stream unchanged.

osi has four screens, switched with `0`-`3`: the Tape (`0`, the
record of the whole run, below), Signal (`1`, when the tokens were used
and by which phase, below), Flow (`2`, the run's phases and what runs
in them, below) and the Store (`3`, what each step has stored, below).
A run opens on its Flow, with `osi <doc>`, `osi watch` and `enter` on
Runs alike. Below 80 columns only the Tape is offered: it shows in
place of the screen you chose, or of the Flow, and `0`-`3` do nothing.
Once the terminal is 80 columns wide or more, that screen shows again.
Selection,
follow, folding, filters and collapsed rows live on `keys::App`
outside the `screen` field, so switching never touches them; each of
the four screens draws its own self-contained header band, status
line, key bar and Totals row (below).

Every screen shares one header band, status line, key bar and Totals
row: `osi <document> · <status> <elapsed>` on the left, the `osi`
word itself animating in place of a separate icon while the run is
live (a static word with `--no-animation`), the screen's own chip
(`TAPE`/`SIGNAL`/`FLOW`/`STORE`) and the clock on the right; below the
screen's own panel, a status line (the run's own latest report once
one has arrived, else the newest finished step, named by its phase,
the items its loops are at and itself); a key bar naming
that screen's own keys; and a Totals row (tokens sent/received and
the total, the run's own deviation from its usual tokens once
history has one, effects done of planned, the ETA and the run's own
cost). `osi watch` names the document from the run's own
`runtime.last_run.orchestration_path`, its own file name alone.

A `report` effect's own events show up in several places: once the
run's first report arrives, the header shows its message (a warning
styled in the theme's own warning colour) in place of the run id,
and it gets its own line in `--log` and (on the Tape and the Flow)
the story. `--theme <name>` (or `OSI_THEME`) paints the whole screen
in one of ten named colour themes (`dracula`, `nord`, `solarized-
dark`/`-light`, `gruvbox-dark`/`-light`, `catppuccin-mocha`/`-latte`,
`tokyo-night`, `one-dark`) or in one of [your own](#your-own-themes)
instead of the terminal's own default
colours; `T` cycles through them live, on every screen osi draws
(a single run's own four screens, Runs and the full-screen step), sharing one theme across
an attach, never persisted past this one session. `osi themes` lists
them all. `--no-animation`
turns the scope icon's own trace off, on both `osi <doc>` and
`osi watch`.

### Your own themes

A theme of your own is one TOML file in the `themes` folder beside
Circuitry's user config: `~/.config/circuitry/themes/ink.toml` is the
theme `ink`. `base` names the theme it starts from, a built-in one or
another file, and `[colors]` has the colours it changes, each written
`#rrggbb`:

```toml
base = "nord"

[colors]
background = "#10141c"
bg_surface = "#1f2633"
text = "#d5dbe5"
accent_primary = "#ffb454"
```

`osi --theme ink` (or `OSI_THEME=ink`) uses it, `T` goes through your
own themes after the built-in ones, and `osi themes` lists every theme
with whether it is light or dark and where it is from (`--json` for
scripts). [Circuitry Studio](../studio/README.md) uses the same files, and
can make and change them.

Eleven main roles make a theme. The others follow one of them, so a file
rarely needs more:

| Main role | What it colours | What follows it |
| --- | --- | --- |
| `background` | the whole screen | `bg_inset`, `statusbar_bg`: a shade darker |
| `text` | text | `selection_fg`, `keyhint_desc`; `fg_muted`, `statusbar_fg` (the header's text): a shade fainter |
| `dim` | faint text | `status_pending`, `status_skipped` |
| `bg_surface` | filled areas, such as Help | `border`, `highlight` (the tint behind a change); `selection_bg`: a shade stronger |
| `accent_primary` | what runs now | `status_running`, `token_in`, `keyhint_key` |
| `accent_secondary` | decisions and loops | |
| `status_info` | information | `border_focused` |
| `status_done` | done | `token_out`, `icon_trace_ok` |
| `error` | errors | `status_failed`, `status_cancelled`, `status_aborted`, `icon_trace_failed` |
| `warning` | warnings | `status_failed_handled`, `icon_trace_cancelled` |
| `on_accent` | text over a status colour | |

A role the file names has the colour it gives, whatever it would follow.
A role that follows one the file doesn't change stays as it is in the
base. Three of the built-in themes, and those that start from them, have
exceptions:

- `dracula`: `border` follows `dim`; `status_info` and `border_focused`
  (a shade lighter) follow `accent_primary`.
- `catppuccin-mocha`: `on_accent` follows `background`; `border` and
  `border_focused` are main roles.
- `catppuccin-latte`: `border_focused` follows `accent_secondary`.

A file with a mistake (not TOML, a role that doesn't exist, a colour that
isn't one, a base that isn't a theme) isn't used: osi says which file and
line on stderr before it opens, and in `osi themes`, and starts with
`terminal` if that was the theme you asked for. A theme can't have a
built-in one's name, or a name that isn't a file's name on every system.
Whether its colours can be told apart is up to you: osi doesn't check
their contrast.

### The Tape (`0`)

osi's own design document (`oscilloscope/design/tui-design.md`) is the
intent this screen implements; this section is what has actually
shipped of it.

The record of the whole run: a row for every phase that has started, in
start order, with its wall time and the tokens and cost of its calls,
and under it rows for its steps -- calls, the branch a decision took
(`◆`) and reports (`▸`). A step's name has the loop passes it is in
(`repo-a › src/orders/window.cs`). The columns are `started`, `step`,
`time`, `tokens`, `cost` and, from 150 columns, `result`: what a step
said or did, and what a phase was made of. The longest time, the most
tokens and the highest cost shown are bold.

Phases always have their rows. When the steps don't all fit, failures
and warnings get theirs first, then the longest calls, then decisions
and reports, and a phase counts the rest: `+ 3 more · longest 0.4s`.
`enter` on a phase gives all of its steps a row, and folds them again.

Below the record are the `━━ Now` rule with the running phase, a row per
running call with what it is doing, and one `ahead` line with the
phases to come and their usual times. While an agent is the only call
running, its row is in the record with its turn and context, and its
finished tool calls are under it, the last eight rows of them; from 150
columns each has what the agent said before it. Reads and searches that
follow each other share a row (`+ 6 reads and searches`), and a row
above counts the earlier calls. On a low list, failures and warnings
have their rows before its calls, but the calls keep two rows: on a very
low one, a failure can go into its phase's count. The call it is in is
the Now row. A Totals row (tokens, the run's own deviation from usual,
effects done, ETA, cost) is pinned above the list's own bottom border.
`p` puts a line under each prompt with the start of what it was sent, or
the end of its reply while it runs; `t` swaps the tokens for each row's
difference from its usual, once there are three finished runs of the
same document. The detail pane shows the selected row's description,
status, type, tokens, its usual tokens and how this run compares, its
share of the run's tokens so far, and the prompt sent and then the
reply, both in full. A tool has its command, exit code and the last 20
lines it printed. A phase has its time, its usual time with the range
over the past runs and in how many of them it did work, its tokens and
its cost. Once the run has ended, the pane is the run's until you select
a row, with the error of every handled failure. `tab` gives the pane the
focus, so that `↑↓`, `PgUp`/`PgDn` and `Home`/`End` scroll it. Below 100
columns there is no pane: `enter` opens a step in place of the list.

A running prompt's own row reads what it is doing and what it has
received so far: `thinking 2.0s`, then `writing · 246 t`. The Totals
row draws the running estimate in the faint style and adds it to the
exact total, settling to the normal style the moment the prompt
finishes. The detail pane follows the end of the reply so far until you
scroll it. Its own Live block shows First token, Received, Sent and Attempt for a running
prompt (`no live figures from this adapter` for a non-streaming one)
in place of the Tokens line, which has nothing exact to show yet.
`osi watch` on `--events` alone drives the same figures from the
latest `progress` line, with no live state to read at all.

When a model has given no sign for 30 seconds, the row says so and counts
on: `nothing for 2m 10s`, on the Flow and in Runs too. In a narrow list it
stands in the place of the time. The step's pane says what that can mean
(on the Flow it has few rows: `enter` opens the step, with all of it):
`pi` and Claude Code print nothing while a model thinks without showing it,
and a model on this computer may still have to be loaded. It also says when
the call ends by itself, such as after 5 minutes without any sign of life
from the server, or 60 seconds after its start because of the prompt's
`timeout_ms`. A server can show signs of life while its model says nothing,
so a silence can last longer than that. It isn't an
error, and it goes with the next word. When a reply comes in one piece
(`runtime.adapters.<name>.stream: false`, or an adapter that doesn't stream)
only the end of the call is said.

A running agent tool's own row reads its turn, the current tool and its
context usage: `turn 4 · bash · ctx 41k`. A finished agent's own row
reads its turns, tool calls and files changed instead -- `3 turns · 12
tools · 2 files +3 −1`.
The detail pane, the full-screen step (shared by the Signal and the
Store) and the Flow screen's own Selected pane all show the same
Agent block for one: Asked, Turn, Tool, Tools, Context, Files,
Tests, Said (the transcript's own last reply; not in the Tape's detail
pane, which has the calls) and Cost (`≥` while it runs), each left
out when the engine never reported it, followed by the transcript
tail (every tailed tool call, newest at the bottom, a running one
with its own elapsed, an ended one with `✓`/`✗` and its own
duration). The tail keeps only as many of the newest calls as the
pane's own height allows, below a row counting the earlier ones
(`… 77 earlier calls`).

A running agent session's own tokens count everywhere too: the Tape
row has them as a prompt's does, the Totals row and every share add the
session's own live totals in, and the run summary's own Largest
names it once it's the biggest step. A stale leftover from an
interrupted session still shows its last known figures, just no
longer faint.

From 150 columns the list has every column; at 100–149 it has no
`result` column. The detail pane shows beside it from 100 columns up.
At 80–99 columns the detail pane drops, and `enter` on a step opens its
details over the list instead. At 60–79 columns the list drops its
`started` column too. Below 60×24, a plain too-small
screen names the minimum each dimension needs against what the
terminal has, and points at `osi --log`.

`↑↓`/`j`/`k`, `PageUp`/`PageDown`, `Home`/`End` and `g`/`G` move over
the Tape's own rows in the order it draws them, phases included, and
turn follow off unless the move lands the selection right back on the
row follow would have picked itself -- `f` toggles follow by
hand. `T` cycles the colour theme; `?` opens Help, listing exactly
this screen's own keys. `Tab` moves into the detail pane and back, `/`
filters the rows and `e` keeps the errors only. The Signal, the Flow and
the Store each have their own keys (below). Below 60×24, every screen --
not only the Tape -- shows the too-small notice instead.

The selection is one, shared across all four screens: switching
with `0`-`3` keeps the same effect selected, wherever it names a
row each screen actually has (the Store's cursor lands on the folded
group that holds it; the Signal selects the row of its ledger the
effect is in, the innermost one shown). Once a run has ended,
the selection starts on the run's own most notable row (a handled
failure, or else the last one), and the detail pane shows the run
summary for as long as it stays there; moving the selection shows
that row's own details instead, and `enter` opens it.

The full-screen step (`enter`, shared by every screen) shows every
section the run recorded for the selected effect, each only when
there is one: Status, Asked (the prompt sent, in full, or a tool's
own command line), Produced (the value in full), Error, Tokens
(including the usual figure and the share), Attempts, Tool (exit
code, stdout, stderr), Decision (condition, branch, the model's own
answer), Loop (one line per pass), the Agent block, and Meta (every
other key the run recorded, folded -- `m` unfolds it). `[`/`]` step
to the previous/next effect that has started, in plan order;
`↑↓`/`PageUp`/`PageDown`/`Home`/`End` scroll the step's own content
instead of moving the selection; `esc` closes it, back on the
screen it was opened from with the same effect still selected.

### `--glance`

`osi <doc> --glance` and `osi watch <dir> --glance` show only the
header line, without the tabs, rewritten in place about once a second;
the final line stays on screen once the run ends. Signals and exit
codes work exactly as `--log`'s own do, and the two flags can't be
combined. `osi watch <dir> --glance --once` prints the current line
once and exits 0, for a tmux status line that runs its own command on
a timer instead of leaving one process attached. When stdout isn't a
terminal, only that one final line is ever printed.

### The Signal (`1`)

When the run's tokens were used, which phase used them, and what is
still to come.

The chart is input tokens per minute. It opens on the whole run, so a
column covers more time as the run gets longer; the title says how
much (`Whole Run · 0.5s per Column`). `+` and `-` zoom through ten
steps, from 50 ms to 1 min per column, and a zoomed chart shows the
latest part of the run. `←` and `→` move a cursor along it, which
gives its column's time and input per minute in place of `Now`. `█` is
new input and `░` is input read again from cache. A call's input is
spread evenly over the time it took, and an agent's over each of its
turns when the engine recorded their starts. A running prompt has no
exact count before its reply, so it isn't drawn; a text beside the
chart says how many those are. The scale is linear and starts at 0.
Its top only grows while the run goes on, and fits the largest column
once the run has ended or the zoom changes. Beside the chart are the
peak of the columns shown with its time, and the rate over the last
minute (`so far` in a younger run, the mean of the run once it has
ended). Under it are the time, `Now`, and each phase's span.

The ledger under the chart has one row per phase, in plan order: a bar
(`▰` used, `▱` still to come), its tokens, its share of the run so
far, the usual tokens from earlier runs with the deviation from them,
its cost, and its calls. A waiting phase shows its usual figures. The
running phase is open: its lanes and their steps, or what its only
call is doing. Finished phases open in the rows to spare, the largest
first; when the phases don't fit, those without tokens fold into one
row, then those ahead, then the smallest finished ones. `Spent` splits
the tokens between agents and prompts, and `Ahead` is what is usually
left of the run. Usual figures and `Ahead` need three earlier runs.

Biggest Calls has the calls by tokens, each with its share of the run,
its turns, its context from the first turn to the last, its cost, and
the part of its input that was read again from cache. The prompts at
one step of a loop share a row, with their average, and the largest of
them have rows of their own when there is room. Calls under 1% of the
run share the last row.

| Key | Action |
|---|---|
| `↑` / `↓` / `j` / `k` | select a row of the ledger, turning follow off; on Biggest Calls, select a call |
| `⏎` | fold or open a phase; on a row that is a single call, and on Biggest Calls, open the step full-screen, and back |
| `tab` | go to Biggest Calls, and back to the ledger |
| `←` / `→` | move the chart's cursor by a column |
| `Home` | move the cursor to the run's start |
| `n` / `End` | go back to now, and follow the running phase |
| `+` / `-` | zoom the chart in and out |
| `f` | follow the running phase again (on by default) |
| `a` | answer what the run asks |
| `0`-`3` | switch screens (Tape, Signal, Flow, Store) |
| `?` | help |

`c`, `q` and Ctrl-C do what they do on the Flow, below. Until you
select a row, the running phase is selected, or, once the run has
ended, the phase that used the most.

The chart is 16 rows high in a terminal of 57 rows and up, and gets
lower down to 6 rows at 47; it has 4 below 30. Below 40 rows Biggest
Calls takes the ledger's place while you are on it, and the steps
inside the lanes are left out; below 30 the phases under the chart and
`Spent`. Below 80 columns the Signal isn't offered: the Tape shows in
its place until the terminal is wide enough again.

### Screen 2 (`flow`): the run's phases, and what runs now

The steps of the run sit on one track, left to right in plan order.
From 100 columns up each phase has its glyph and whole name, the time it
took (or has taken so far), and, once it has finished, the tokens of
every call under it. When the phases don't fit in one row, `Start` and
`End` go first and the track then wraps onto a second row. `▾ Now`
stands over the running phase. At 80–99 columns the track is one row of
glyphs (see Sizes below).

From 100 columns up a finished phase shows what happened in it below its station (`└`): the
steps that failed (`✗`, in the warning colour when the run carried on),
its warnings (`▲`), the `if`s that took `else` (`◆ clean_first → else`),
and how many took `then` (`+1 routine`). When the running calls need the
rows, all of these fold away; the Story keeps every one.

Below the track, at every size, the running phase is opened under a rule
with its name and how many calls run in it
(`build  ⟳ repos · 2 at once · 8 running`):

- a row per **lane**, a branch or pass running side by side with others:
  its time and its own steps, with a running loop's count
  (`✓ plan_files ─ ● edit_files 3 of 10 ─ · compile`), or only the
  running one at 80–99 columns;
- a row per **call** under its lane: a prompt with what it is doing
  (`thinking 2.0s`, `writing · 210 t`, or `nothing for 2m 10s` when its
  model has been silent), a tool with the last line it
  wrote, or its command, an agent with its turn, its open tool and what
  that tool is working on, and its context size;
- when there isn't room for them all, a last row that counts the others
  (`+ 1 more running · 3 more done · 3 waiting`). Lanes come first, then
  running calls.

A pass that hasn't started is named by its loop's `label:`, or by its
item. `enter` on a phase or lane made of other steps shows
those steps as a track of their own, `esc` goes back out, and `[`/`]`
step through a sequential loop's passes. A breadcrumb above the track
says which level is shown (`run › rounds 2 of ≤6`).

`t` shows the same run against time, and `t` again goes back:

- the first row says how much time a column is (`1.1s per column`), over
  a row of ticks. A `?` among them is where the run only waited for you, which takes
  no room, and the first row says how long that was;
- every phase has a line with its name, its time and its span, where `◆`
  marks a decision, `✗` a failure and `▲` a warning. Beside the span
  stand the failures and warnings by name, each `if` that took its
  `else`, and how many other decisions there were (`+2 routine`);
- calls that ran side by side have bars below their phase, and share a
  row where they fit (`8 at once · 9 rows`). A bar is green, or in the
  colour of a handled or unhandled failure. When there isn't room for
  every row, those with the least time in them are left out first.

There `↑↓` selects a call and `←→` a phase; while osi follows a running
run, `←→` moves long names sideways. In a resumed run, a phase that had
finished before it began has only its name and its time.

The Selected pane (bottom left, or bottom right at 100 columns and up)
shows whichever pass, station or decision is selected: a pass as
Status (its own currently active step, elapsed time and slot), one row
per named step it ran with tokens and deviation, and Produced (the
last such step's own output); a plain station the same asked/doing/
produced shape the Tape's own full-screen step view already has,
plus Attempts, Tool and Meta when the step has them, or, for an
agent step, the same shared Agent block as the Tape's own
detail pane and full-screen step -- Asked, Turn, Tool, Tools,
Context, Files, Tests, Said and Cost, then the transcript tail. The
pane's title says which container the step is inside (`gate › reply`).
The Story pane (bottom right, 100
columns and 30 rows and up only) is the run's own notable events in
order -- run start, each decision (inferred ones included), each loop
starting (`⟳ drafts · 3 passes · 2 wide`, an unbounded loop's own width
reading its pass count instead; synthesized here since `--log` writes
no event for a loop merely starting), each report, each failure and
run end.

Sizes:

1. 100×30 and up: the track above the Selected and Story panes, side by
   side, roughly at the golden section;
2. 80×24 up to that: the Story pane is
   dropped -- the Selected pane takes the whole lower band;
3. 80–99 columns, at any height: the track is one row beside the
   breadcrumb, a glyph for each phase and then the running phase's
   place, name, time and usual time
   (`✓✓✓●······ 4/10 build 13.9s of ~46s`). The row below it has the
   phases still waiting and counts those without room
   (`ahead  check ~24s · fix ~17s in 4 of 10 · 2 more`). Decisions and
   `▾ Now` are left out, a lane shows its running step only, and the
   Totals row leaves out the cached input, the phases that may still run
   and `Effects`. The timeline (`t`) keeps its rows;
4. below 80 columns: the Flow isn't offered. The Tape shows in its
   place until the terminal is wide enough again.

Follow is on when the TUI starts: the Flow shows the run's own steps and
selects the first running pass or call below the rule, or a step that waits
for your answer. `←`/`→` scroll the rows
below the rule sideways, turning follow off; with follow off, or once
the run has ended, they select a phase instead, `■ Start` included.
`↑`/`↓`/`j`/`k` select a row below the rule, a lane or a call, turning
follow off the same way, and back on the moment the selection lands
back on the row following selects; `PageUp`/`PageDown`/`Home`/`End`/`g`/`G` are
no-ops here, there being no tree left to page or jump through. `⏎`
opens the current selection full-screen, the same toggle the Tape's
and Signal's own `⏎` already share, armed only while something is
actually selected. `f` follows again, at the run's own level.
`0`-`3` switch screens; `?` opens Flow's own Help, listing
exactly its own keys and the globals every key bar shares.

| Key | Action |
|---|---|
| `←` / `→` | following a live run: scroll the rows below the rule, turning follow off; otherwise: select a phase |
| `↑` / `↓` / `j` / `k` | select a lane or call below the rule |
| `⏎` | show the selected container's own steps; on a step or decision, open it full-screen, and back |
| `esc` | one level back out; from the run's own level, back to Runs when the run was opened there |
| `[` / `]` | the previous / next pass of a sequential loop |
| `f` | follow the run again, at its own level (on by default) |
| `a` | answer what the run asks |
| `0`-`3` | switch screens (Tape, Signal, Flow, Store) |
| `?` | help |
| `c` | cancel, with a confirm (the same as a confirmed `q`) |
| `q` | quit — asks first if a run is going; with nothing running, quits at once; in `osi watch` on a still-going run, detaches at once with a distinct ending (`■ detached (the run is still going)`, exit 0) |
| Ctrl-C | checked before any dialog, never merely dismissing one: cancels at once with no confirm while something's running, quits at once with nothing running, and in `osi watch` always just detaches |

The token rule is the same everywhere a count shows up (the header, the
rail and the Selected pane): a node's own `tokens_sent_total`/`tokens_received_total` when present,
falling back to `tokens_sent`/`tokens_received` otherwise — the same pair
both `cof`'s and electricity's own `runtime.last_run.totals` are built
from, so a retried prompt can never make one surface disagree with
another. There is no live *output* count: both engines report a prompt's
tokens only once it finishes. Where a node reports cached input (`meta.
tokens_cached_in`, already part of `tokens_sent`), a one-line Tokens
figure (the header, the Flow's own selected-pass pane) adds a muted `(N cached)` right after the sent one,
dropped first if the line runs short of room; a key/value pane with its
own `Tokens` field (the Tape's detail pane, and the full-screen step view
shared by the Signal and the Store) instead shows it on a separate
`Cached` line right under `Tokens`. Every token count is formatted the
same one way too (`369 t`, `18.0 kt`, `142 kt`, `2.1 Mt`), and so is every
duration,
everywhere one shows up (`0.4s`, `6m12s`, `2h05m`, `3d04h`) —
`oscilloscope_core::format`'s one formatter each. Clock times (`HH:MM:SS`
in the log, the story, the header's own `since 11:04:58` while a run is
going and `11:04:58–11:31:10` once it has ended, and the innermost loop's
ETA as `ETA ~11:42`) go through the binary's own real local zone, resolved
per timestamp.

The engine exiting does not, on its own, end the TUI: the header, every
station's final status and the Selected pane stay live on whatever the run
ended with until the user leaves with a confirmed `q`, a Ctrl-C cancel, or
an external `INT`/`TERM`/`HUP` to osi itself (a `SIGHUP` never waits for a
key — the terminal is gone by definition). Short of one of those three, a
run that finishes on its own stays up for `q`/Ctrl-C to leave.

The recorded run in `design/fixtures/lanes`, 36 seconds in, at 120×30:
two repositories changed side by side, each with its files four at a
time:

```
 osi  change · verdant-warbler · ● Running 36.1s                                                       FLOW    17:48:02 
╭─ Flow · 20/50 · ▰ = 500 t · Following ───────────────────────────────────────────────────────────────────────────────╮
│ run                              ▾ Now 17:48:02 · 36.1s                                                              │
│ ✓ intake ── ✓ plan ── ✓ setup ── ● build ── · check ── · fix ── · verify ── · ship ── · release ── · report          │
│ 0.4s        20.4s     1.5s       13.9s                                                                               │
│             218 kt                                                                                                   │
│ ╶─ build  ⟳ repos · 2 at once · 8 running ─────────────────────────────────────────────────────────────────────────╴ │
│ ╠═ ● repo-a                                13.9s  ✓ plan_files ─ ● edit_files 3 of 10 ─ · compile ─ · test           │
│ ║  ╠═ ● src/orders/guard.cs                 9.7s  prompt · writing · 210 t                                           │
│ ║  ╠═ ● src/api/orders_controller.cs        2.2s  prompt · thinking 2.0s                                             │
│ ║  ╠═ ● src/api/contracts/order.cs          2.0s  prompt · thinking 1.8s                                             │
│ ║  ╚═ + 1 more running · 3 more done · 3 waiting                                                                     │
│ ╚═ ● repo-b                                13.9s  ✓ plan_files ─ ◆ clean_first → else ─ ● edit_files 2 of 12 ─ · co⋯ │
│    ╠═ ● ui/cart/controller.ts              10.1s  prompt · writing · 246 t                                           │
│    ╠═ ● ui/orders/list.ts                  10.1s  prompt · writing · 228 t                                           │
│    ╠═ ● ui/orders/detail.ts                 1.6s  prompt · thinking 1.4s                                             │
│    ╚═ + 1 more running · 2 more done · 6 waiting                                                                     │
│──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────│
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -35% Usual  20/50 Effects  ETA 17:49:43  Cost —                        │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ Pass 1 · pass 1 · Selected ───────────────────────────────╮╭─ Story · Decisions and Failures ───────────────────────╮
│ Status   ● Running  edit_files · 9.7s · slot 1             ││ 17:47:46 ◆ reuse_checkout → else                       │
│ Plan_files✓ Done  ↑29.9k (23.6 kt cached) ↓162 · 30.1 kt  -││ 17:47:48 ⟳ repos · 2 passes · 2 wide                   │
│ Edit_files⟳ pass 4 of 10                                   ││ 17:47:51 ◆ clean_first → else                          │
│                                                            ││ 17:47:51 ⟳ iter_1 › edit_files · 12 passes · 4 wide    │
│                                                            ││ 17:47:51 ◆ clean_first → then                          │
│                                                            ││ 17:47:52 ⟳ iter_0 › edit_files · 10 passes · 4 wide    │
╰────────────────────────────────────────────────────────────╯╰────────────────────────────────────────────────────────╯
 ✓ build › repo-a › edit_files › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago                          
 ←→ Scroll  ↑↓ Lane  enter In  esc Out  [/] Pass  f Follow  t Timeline  0-3 Screens                      ? Help  q Quit 
```

### The Store (`3`): what the run has stored

A list on the left has every value the run has stored so far, by phase
and step, with when it was written and how big it is. The running phase
is open down to its lanes; a finished one is one row. From 150 columns,
and under 100, a last column says what each value holds: a failed step's
error, and for a group how many values are in it, how many steps failed
and, while it is folded, their names.

The selected entry is on the right: what wrote it, when, how long it
took, its type and size, the reference a document uses for it
(`{{prime.build.repos.iter_0.plan_files.value}}`) and the whole value,
JSON indented. Under 100 columns it is below the list, with only its
name, its reference and the value. While osi follows, it is always the
newest value, or the step that waits for your answer, with its question
in the place of the value.

The list ends with Files and Calls Out. Files has each file an agent
wrote or edited in this run, with its last write and the step that made
it, as the agents' transcripts have them; shell commands can write files
osi doesn't see. Calls Out has each call to an HTTP service, a database
or an MCP server: its method and address, `✗` for a failed one, and, once
selected, the request and the reply.

A list with more rows than its pane folds what it needs to: Files and
Calls Out into one row (always one row under 100 columns), then the
finished phases, the lanes the cursor isn't in, and what the cursor's
lane stored before its running step. `⏎` on such a row opens it.

`/` searches: the list keeps the entries whose key or value has the
text, in any case, in the groups they are in, and `esc` ends the search.

| Key | Action |
|---|---|
| `↑↓` / `j`/`k`/`PageUp`/`PageDown`/`Home`/`End`/`g`/`G` | select a row, or scroll the value once inside it |
| `⏎` | open or fold a group; open a value's own step full-screen, and back |
| `Tab` | into the value to scroll it, and back (`esc` too) |
| `y` | copy the reference to the terminal's clipboard |
| `/` | search keys and values: type the text, then `⏎`; an empty text or `esc` ends the search |
| `f` | follow the newest value, or stop following |
| `a` | answer what the run asks |
| `0`-`3` | switch screens (Tape, Signal, Flow, Store) |
| `?` | help |
| `c` | cancel, with a confirm (the same as a confirmed `q`) |
| `q` | quit -- asks first if a run is going; with nothing running, quits at once; in `osi watch` on a still-going run, detaches at once with a distinct ending (`■ detached (the run is still going)`, exit 0) |
| Ctrl-C | checked before any dialog, never merely dismissing one: cancels at once with no confirm while something's running, quits at once with nothing running, and in `osi watch` always just detaches |

`y` uses the terminal's own OSC 52 sequence, so it works over SSH; some
terminals need it allowed in their settings (tmux: `set-clipboard on`).

Below 80 columns the Store isn't offered: the Tape shows in its place
until the terminal is wide enough again.

`design/frames/store--build--187x61.png` shows it.

Raw mode and the alternate screen are entered once and restored on every
exit path — a normal end, osi's own error, a panic (a panic hook), and a
forwarded `SIGINT`/`SIGTERM`/`SIGHUP`, forwarded to the engine as the same
signal it was — the same `SIGKILL` exception as the supervision section
below. Quitting while osi is running the engine cancels the run first (the
confirmed `q`/`c` dialog, or Ctrl-C): osi never leaves the engine running.

`oscilloscope/` is its own Cargo workspace, versioned in lockstep with the
rest of this repository (`pyproject.toml`, `electricity/Cargo.toml`). It
depends on `electricity`'s `electricity-compiler` and `electricity-bytecode`
crates by path, to compile a document into the plan tree it displays, on
either engine.

`osi man [watch]` shows osi(1)/osi-watch(1) through `man` on a terminal, or prints
its roff when piped or given `--roff` -- it works even where `MANPATH` doesn't
reach the release archive's own `man/man1/`.

## Build and test

From the repository root:

```bash
cd oscilloscope
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```

`cargo build --release -p oscilloscope` produces the `osi` binary at
`target/release/osi`.

## Layout

```
oscilloscope/
  Cargo.toml                 # workspace; path deps on ../electricity/crates/{electricity-compiler,electricity-bytecode}
  crates/
    oscilloscope-core/       # no terminal code, so a future GUI can reuse it (render.rs: the TUI's own render model, data_store.rs: the Store's list and selected value)
    oscilloscope/            # the `osi` binary: clap CLI, the plain stream, and the ratatui/crossterm TUI (tui.rs, keys.rs, terminal.rs, store_view.rs: the Store, transcript_files.rs: the files its agents wrote)
```

## Read more

- [`DESIGN.md`](DESIGN.md) — the full design: measurements of what
  `cof`'s live state and a new `--events` stream show, the inference
  rules, engine launching, architecture and milestones.
