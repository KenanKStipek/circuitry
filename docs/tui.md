# Terminal UI — app chrome

The TUI is the Textual app behind `cof tui` (and a bare `cof` on a TTY). It
needs the library `textual`, which doesn't come with Circuitry: `cof tui` says
how to add it, and so does [How to add a library](tools.md#how-to-add-a-library).

This page documents the shell — navigation, keys, layout breakpoints, logging
and the test harness — and the views that have landed. Views still to come
(Inspect) render a placeholder until they do.

| Key | View |
| --- | --- |
| `1` | [Library](#library-view-1) |
| `2` | [Run](#run-view-2) |
| `3` | Inspect — placeholder |
| `4` | [Runs](#runs-view-4--the-state-inspector) |
| `5` / `6` | [Doctor / Settings](#doctor-5-and-settings-6) |
| `7` | [Validate](#validate-7) |
| `8` | [Chat](#chat-8--build-an-orchestration-by-talking-to-it) |
| `9` | [Profiles](#profiles-9--edit-a-named-profile) |

## Keymap

| Key | Action |
| --- | --- |
| `1`–`9` | Jump straight to a view, in registry order |
| `Tab` / `Shift+Tab` | Cycle forward/backward through home and every view |
| `Ctrl-N` / `Ctrl-B` | Move the keyboard to the next/previous widget on this screen |
| `Enter` | Open the highlighted view from the home list |
| `?` | Toggle the help overlay |
| `q` / `Esc` | Back to home; from home, quit |
| `Ctrl-C` / `Ctrl-Q` | Quit, from anywhere, always |

`q` and `Esc` are deliberately "back then quit": quitting is never more than
one level away, and never a surprise from inside a view. `Ctrl-C` and `Ctrl-Q`
are bound with Textual `priority` so they win over the screen-level copy
binding — and over anything a modal might want.

Taking `Tab` for the views leaves a screen's own widgets with no way to hand
the keyboard on, which is what `Ctrl-N` / `Ctrl-B` are for: they are the focus
ring, and they are the reason every dropdown, box and button in this app is
reachable without a mouse. `tests/tui/test_walkthrough.py` walks each view's
ring and asserts it visits everything the screen can focus.

One rule the binding table cannot state for itself: **the number keys are
live, but a focused text box still gets to keep the digit** — otherwise a
pipeline called `step2` would be unnameable. `Esc` and `Tab` are the way out
of a box, and the help overlay's footer says so.

A screen holding unsaved work can put itself in front of that: `show_view` and
`show_home` route through `CircuitryScreen.confirm_leave(proceed)`, whose
default is to call `proceed` immediately. Overriding it covers the number keys,
`Tab` and `q`/`Esc` in one place — see [Profiles](#profiles-9--edit-a-named-profile).

Views replace one another rather than stacking, so the screen stack is never
deeper than home + view (+ the help overlay).

## Help overlay

`?` opens a modal built from `app.active_bindings` — the same table Textual
dispatches keypresses through — so the overlay cannot drift from the real
keymap. Rows are grouped:

- **Global** — the app's own bindings (view keys, navigation, quit)
- **This screen** — bindings declared by the screen you were looking at
- **Focused widget** — bindings of whatever currently has focus

Bindings Textual marks `system=True`, disabled bindings and bindings without a
description are left out. A new binding on a screen shows up in the overlay
with no extra work; there is no hand-maintained help table anywhere.

## Resize safety

`circuitry.tui.layout` holds the primitives:

- `size_classes(width, height)` → the CSS classes for a viewport
- `ResponsiveLayout` — mixin that stamps those classes on mount and on resize
- `fit(text, width)` — truncate with an ellipsis, never raise
- `key_column_width(available)` — column sizing for key/description lists

Two breakpoints drive the stylesheet:

| Class | When | Effect |
| --- | --- | --- |
| `-compact` | width < 48 | padding and borders drop, secondary copy hides |
| `-tiny` | width < 24 or height < 8 | header and footer hide; every row goes to content |

Every screen body is a scroll container, which is what keeps a full-size view
renderable in a 10x4 terminal. The suite renders each screen from 80x24 down
to 1x1 and asserts the frame stays rectangular.

## One theme

Nothing in the TUI names a colour. CSS rules use Textual's `$` tokens
(`$success`, `$error`, `$text-muted`), and the handful of places that build a
Rich `Text` by hand — the run tree, mainly, which cannot write a `$token` —
resolve one through `circuitry.tui.theme`:

- `status_style(status, app.theme_variables)` → the Rich style for a row
  describing an effect in that status, coloured by the **running** theme
- `theme_colour(name, variables)` → one variable, with CSS-only values (`auto
  60%`) dropped rather than handed to Rich
- `OK_GLYPH` / `BAD_GLYPH` → the tick and the cross, re-exported from
  `execution.GLYPHS` so a view reporting a verdict uses the same marks the run
  tree uses for a finished and a failed effect

That indirection is the whole light-terminal story. A hard-coded `green` is the
terminal's bright green on any background; `$success` under Solarized Light is a
dark olive. `tests/tui/test_theme.py` enforces both halves against the source:
no module may write out an ANSI colour name, and no module may draw a glyph
that means the same as one already in `GLYPHS`. Both are checked against the
files rather than against a rendering, because the failure mode is a *new* view
hard-coding a colour — which a snapshot of today's views would never notice.

## Logging in TUI mode

A log record written to stdout while Textual owns the screen shreds the frame.
`circuitry.tui.log.tui_logging()` wraps the app run and, for the duration:

- detaches *console* handlers (stdout/stderr `StreamHandler`s, and
  `rich`-style handlers whose `console.file` is stdout/stderr) from the root
  and `circuitry` loggers;
- leaves every other handler alone — file handlers keep receiving records, so
  a configured log file is complete;
- parks a `NullHandler` on any logger left with none, so Python's
  `logging.lastResort` cannot write warnings to stderr;
- restores the original handlers on exit, including when the app crashes.

## Library view (`1`)

Three panes: the category tree, the orchestrations in the selected category,
and a detail pane rendering that entry's manifest metadata.

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move through the tree or the list (whichever has focus) |
| `Ctrl-N` / `Ctrl-B` | Walk the ring: search → tree → list → detail pane |
| `/` | Search name, intent and tags across the **whole** library |
| `Esc` | Clear an active search; on a clean view, back to home |
| `Enter` | Run the highlighted orchestration (hands it to the Run view) |
| `e` | Eject the highlighted orchestration into the current directory |
| `s` | Cycle the source filter: all → each configured source → all |
| `r` | Refresh the fetchable sources in scope |

Everything on screen comes from
`circuitry.cli.library_sources.LibraryRegistry` — the same reader behind
`cof list`, `cof info`, `cof run` and `cof library refresh`, so the TUI cannot
show something the CLI disagrees with, and a new source type appears here for
free. See [library-sources.md](library-sources.md) for how sources are
configured.

**Search** is ranked, not just filtered: an exact name (or last segment) wins,
then a prefix, then a substring in the name, then a hit in the intent or tags,
and finally a fuzzy subsequence. Because a search inside one category would
hide matches in the others, starting a search resets the tree to *All*. A query
that matches nothing gets a written-out empty state — what was searched, what
else to try, and that `Esc` clears it — rather than an empty box.

**Sources.** With only the bundled curation library configured — the default —
the view looks exactly as it always has. Configure more than one source and
each row grows a `[source]` badge, the detail pane grows a **Provenance**
block (type, and for a `github` source its repo, ref, pinned SHA and
fetched-at), and the status line names the source scope. A bare name that more
than one source claims is listed source-qualified (`hub:summarize`), which is
the same spelling `cof run` accepts to disambiguate it.

**Refresh** (`r`) is the only thing in the view that touches the network, and
it runs on a worker thread: the list stays scrollable and searchable while a
fetch is in flight, and the status line says what is being fetched. With a
source filter active it fetches just that source. A failed fetch is a designed
state, not a blank screen — the previously cached entries stay exactly where
they were, under a banner carrying the failure and saying they may be stale. A
`github` source that has never been fetched shows a "press `r` to fetch" panel
plus the same notice `cof list` prints.

**Run** (`Enter`) and **eject** (`e`) are uniform across sources: both act on
the file the registry resolved the entry to, which is the file `cof run` and
`cof eject` would use for the same name. An existing file is never clobbered
silently: a modal asks first (`y` overwrites, `n`/`Esc` keeps the file), and
the status line reports what happened. The default eject destination is
`<category>/<name>.yml`, relative to the current directory, and `<name>.yml` for
an entry of a library of yours, wherever its file is in there. A library entry
stays limited to `runtime.complexity`, `runtime.limits` and `runtime.state` when run this way,
whatever its source — bundled, folder or github — the same as `cof run
<library name>`; see [Host settings versus orchestration documents](threat-model.md#6-host-settings-versus-orchestration-documents).

## Run view (`2`)

`2` opens the launcher. Three steps, top to bottom:

1. **Pick** — the dropdown lists orchestration files found next to you (the
   working directory and `./orchestrations/`, one level deep, filtered to files
   that actually declare `effects`) followed by the bundled curation library.
2. **Fill** — selecting an orchestration reads its `interface.inputs` and
   generates one box per declared input. Required inputs are marked with `*`,
   the declared `type` is shown, `description` becomes the placeholder, and a
   declared `default` is prefilled. Values are parsed to their declared type
   before launch — `number` and `boolean` accept the obvious spellings,
   `array` and `object` take JSON. Failures are reported under the offending
   field and nothing is launched. A blank optional field falls back to its
   default, or is left out of `initial_state` entirely.
3. **Launch** — `Ctrl-R` or the button. The adapter and model dropdowns
   override resolution for this run only (they map to
   `RunRequest.adapter_override` / `model_override`, which rank above the
   orchestration's own `adapter`/`model`); left on `—` they change nothing.
   Adapter options come from the adapters you have configured, minus
   `host_claude`, which can only be injected at runtime.

   Model options are whatever config and the selected orchestration name,
   plus whatever the picked adapter reports from its optional
   `list_models()` hook (see
   [Adapter Conformance](./adapter-conformance.md)) — installed Ollama
   tags, CyberDiner tiers, current Claude models. That question is asked
   on a worker thread with a note under the dropdown while it is in
   flight, so a sleeping daemon never freezes the UI; an adapter that
   cannot answer just leaves the list as it was. The same data is
   available from the CLI as `cof list --models <adapter>`.

   No enumeration is complete, so the list always ends with `custom…`,
   which swaps the dropdown for a free-text box that accepts any model
   string — parity with `cof run --model`. Enter on an empty box gives
   the dropdown back.

   Four more dropdowns — Scoring, Routing, Decomposition, Splitting — are
   tri-state (`— default` / `on` / `off`), the same switches
   `cof run --scoring/--routing/--decompose/--split` flip: left on
   `— default` a launch resolves exactly as configured; picking `on`/`off`
   maps to the matching `RunRequest` override. See [Complexity
   Configuration](./complexity-config.md) for what each switch does.

`Tab` belongs to view navigation, so `Enter` is what walks the form: it moves
to the next field and, from the last one, lands on Launch. `Ctrl-N` / `Ctrl-B`
walk the whole setup pane — picker, generated inputs, adapter, model, Launch —
which is how the two dropdowns are reached without a mouse.

With nothing to run (no orchestration files, no library on the path) the
picker says so in place of offering an empty dropdown, and the totals footer
stays hidden until there is a run to total.

The run itself executes `runtime_shim.run` on a worker thread, so the UI never
blocks. Its `state_observer` is pure — it deep-copies each snapshot before
handing it to the UI and never writes back, so a run driven from the TUI ends
in exactly the state a plain `cof run` produces (there is a fixture that
asserts precisely that). Snapshots and the final result come back as Textual
messages posted from the worker thread.

`Ctrl-X` (or the Cancel button) requests cancellation: the observer raises on
the next state write, the runtime unwinds through its ordinary error path, and
the result is a normal failed `RunResult`. Nothing is left half-torn-down.

The status line carries the run's headline — `Running…`, `Done`, `Failed: …`,
`Cancelled` — and adds the latest report's own line underneath once one has
arrived (see Reports, below). `RunScreen.last_result` holds the finished
`RunResult`.

Logic that is not a widget lives in `circuitry/tui/launch.py` (discovery, the
typed form, override options, `RunSession`) and is tested without booting an
app.

### Watching it run

The right-hand pane is the execution view (the panes stack below the compact
breakpoint). It is drawn from two things: the *plan* — the orchestration's own
structure, read as soon as you pick a file, so the shape is visible before you
commit — and the run's *events*.

```
├─ ✓ items (1.5s, ↑7 ↓13)
└─ ◐ over_items each
   ├─ ✓ iter 0
   │  └─ ✓ handle (1.5s, ↑7 ↓13)
   └─ ◐ iter 1
      └─ ◐ handle
↑14 ↓26 tok  ·  4.2s  ·  2/4 effects
```

Glyphs: `·` pending, `◐` running, `✓` done, `✗` failed, `⊘` skipped (compiled
out). Each row carries its elapsed time and token counts once its effect
lands; a failure is printed underneath the row it belongs to, together with the
`on_error` policy that decided what happened next (`↳ adapter timed out
[on_error: continue]`). Loops grow `iter n` children as they iterate — until
the first one lands the body is shown as a preview — and a named conditional
shows both branches until it decides, then only the branch it took.

The footer aggregates the run: tokens sent and received summed over every
effect's `meta` in state (including effects the tree cannot show, such as a
sub-orchestration's internals), wall-clock elapsed, and effects finished out of
those known so far — a number that grows as a loop discovers its iterations.

Three event sources feed it:

- **`state_observer`** — full state snapshots. The runtime publishes one as
  each effect lands, which is what fills in statuses, timings and tokens.
- **`effect_observer`** — `RunRequest`'s per-effect hook, the same one runtime
  plugins see as `on_effect_complete`, carrying `(effect_path, effect_node)`.
  Its counterpart `effect_start_observer` (`on_effect_start`) fires the same
  payload before an effect dispatches.
  Parallel work shows up through both sources while it runs: a `flow: tree`
  loop's iterations and a parallel dynamic's branches fire these hooks from
  their worker threads at their full path, and each state snapshot overlays
  the branches' progress so far, so a parallel sibling is marked off as soon
  as *it* is done rather than when the last sibling finishes.
- **`report_observer`** — `RunRequest`'s report hook, the same one runtime
  plugins see as `on_report`, carrying `(path, level, message, data)`. Feeds
  the run log and the status line (below), not the tree — a report never
  fires `effect_start`/`effect_complete` and has no row of its own there.

#### The complexity column

When `runtime.complexity.scoring` is on, a column to the left of the tree
reports each prompt effect's score and band:

```
 62 high  ├─ ◐ draft
  —       ├─ · polish
          └─ · save
```

It is fed by `effect_start_observer`, not by the completion hook, and that is
the whole point. `core/prompt.py` writes `meta.complexity` *before* the model
is called, so the score is knowable while the effect is still running — which
is when it is worth knowing. A column populated on completion would report how
hard a prompt was after there was nothing left to do about it.

Absences are the common case and are drawn as such. `—` marks a prompt with no
score: scoring off, or the effect not yet reached. Rows that could never carry
one — loops, conditionals, `iter n` groups, tools — are left blank rather than
dashed, because a column of dashes down the structural rows reads as breakage.
A run where *nothing* is scored draws no column at all.

On a narrow terminal the column gives ground, never the tree. The tree's
`MIN_TREE_WIDTH` cells are not negotiable, so as the pane shrinks the column
first drops the band name and keeps the number, then drops out entirely:

```
120 cols        100 cols         80 cols       60 cols
 62 high  ├─…    62 high  ├─…     62  ├─…      ├─ ◐ draft
```

A truncated effect name costs more than a hidden score, and the inspector shows
the score in full either way.

Bands come from `runtime.complexity.routing` when a band table named one, so
the view never contradicts the router. With no table there is still a number to
describe, and `circuitry/tui/complexity.py` supplies the default names —
`low` / `moderate` / `high` / `severe`, quartiles of the 0–100 range.

A `use` effect runs another orchestration, whose shape is nowhere in the file
being run, so its rows come from state: the runtime mirrors the child's
effects under the use node as they execute and the tree grows a row per child
(and per grandchild, for a `use` inside a `use`). In declared-outputs mode the
child's effects give way to the mapped value once the child lands, so the rows
collapse back to the single `use` row the parent actually keeps.

Because state is published when an effect *finishes*, the effect currently in
flight would otherwise look pending. The view infers it from the structure
instead: under a running chain the next unfinished effect is under way; under
a running `flow: tree` node, all of them are.

Repaints are coalesced onto a 10 Hz tick rather than done per event, so a
chatty run cannot starve the input queue — cancelling still lands immediately
mid-run.

The model behind all of this — plan parsing, the snapshot overlay, the
aggregates and the rendered rows — lives in `circuitry/tui/execution.py` and
has no Textual import, so it is tested by feeding it states directly.

#### Reports

A `report` effect (#605) never shows up in the tree — it fires neither
`effect_start` nor `effect_complete`, so it isn't work the tree can mark
off — but it still reaches the Run view through its own `report_observer`.
Below the tree, a run log grows one line per report, `▸ <message>`: the
message's first line only, capped at 120 characters, the same rule `osi`
applies. A `level: warning` report's line is styled in the running theme's
own warning colour, the same lookup the tree's `RUNNING` rows use rather
than an ANSI name.

The status line tracks the latest report too, on a line of its own under
whatever headline it already carries (`Running…`, `Done`, ...) — a new
report updates it immediately, not only on the next state snapshot, and it
stays visible once the run finishes. A fresh launch, or picking a different
orchestration, clears both the log and the status line's own report line.

`RunScreen.log_text` is the run log as plain text, for tests and for an
embedder that outlives the widget, the same role `tree_text`/`footer_text`
play for the tree and footer.

## Runs view (`4`) — the state inspector

Where the Run view answers *what is happening*, `4` answers *what is in
state*. Circuitry state is a nested dict and every template addresses it by
dot-path, so the view is a filesystem browser over that dict: the tree on the
left, the selected node in full on the right.

```
▼ demo.yml                          │ prime.draft.value
├── ▼ prime  {6 keys}               │ string · 342 chars · 1 line
│   ├── ▼ draft  {2 keys}           │
│   │   ├── value  "Cybernetics is  │ meta — prime.draft
│   │   └── ▶ meta  {6 keys}        │   status      ✓ done
│   ├── ▶ over_items  {3 keys}      │   adapter     openai
│   └── ▶ gate  {2 keys}            │   model       gpt-6-luna
├── topic  "cybernetics"            │   tokens      ↑120 ↓340
└── ▶ runtime  {2 keys}             │   created     2024-05-01T10:00:00+00:00
                                    │   completed   2024-05-01T10:00:04+00:00  (4.0s)
```

| Key | Action |
| --- | --- |
| `↑` / `↓`, `Enter` | Move through the tree; expand or collapse a node |
| `y` | Copy the highlighted node's dot-path |
| `o` | Jump to the path box (open a saved state file) |
| `Esc` | Leave file mode; on the run source, back to home |
| `Ctrl-R` | Replay the last `cof run` |
| `Ctrl-X` | Cancel a replay in flight |

**Rows** show the key and a one-line preview by type — `{6 keys}`, `[2 items]`,
`"text…" (342 chars)`, `true`, `null`. **The detail pane** is where a truncated
value is expanded: the path, the type and size, the `meta` of the effect the
value belongs to (a value inherits its effect's meta, so `prime.draft.value`
still reports the adapter, model, tokens, timestamps and error that produced
it), and then the value itself — verbatim for strings, pretty-printed JSON for
structures.

**A scored effect gets one section more.** Between the meta panel and the value
sits the signal breakdown behind its complexity score — every signal the scorer
weighed, strongest first, with the points it added, its share of the total, and
the scorer's own one-line note. The signals that account for most of the number
are marked `▸` and named again underneath, because "which signals dominated" is
the question the pane exists to answer:

```
  complexity   62.0/100  high  (rendered)
  …
complexity signals
  ▸ prompt_size     40.0   65%  ~900 tokens of rendered prompt
    output_schema   15.0   24%  schema depth 2, 6 field(s)
    keywords         7.0   11%  matched analyze, compare
  dominated by prompt_size
```

A `~` after a signal's name means the measurement was inferred rather than
observed — a template's size standing in for a rendered prompt's. Effects with
no score show no section at all rather than an empty one.

**`y` copies the dot-path** exactly as a template would write it —
`prime.over_items.iter_0.handle.value` — which is the point of the view: find
the value, copy its address, paste it into `{{…}}`. A key that is not a plain
name gets the bracket form (`prime["a.b"]`) rather than a path that would not
resolve.

Three sources feed the same tree:

- **live** — the run in flight. Runs publish each snapshot into a `StateStore`
  the *app* owns, not the screen, so a run launched from the Run view keeps
  filling this in after you navigate away from it. The view polls the store on
  a 5 Hz tick; publishing is a reference swap under a lock, so watching never
  makes the run wait.
- **post-run** — the same store once the run has landed.
- **file** — a JSON document written earlier by `cof run --out` or
  `--live-state`. Type its path in the box (`o` jumps there) and `Esc` hands
  the view back to the run. File mode ignores live snapshots on purpose:
  opening yesterday's state must not be overwritten by today's run.

A file that is missing, is a directory, is too large, is not JSON or does not
hold an object gets a written-out error state — what is wrong, and what to try
next (a half-written `--live-state` file is an ordinary thing to catch
mid-write, so that hint says to open it again in a moment). Nothing raises.

**Redaction** is not re-applied here. `runtime.effective_settings` is redacted
by `circuitry.cli.redaction` on the way *into* state; the inspector shows what
is stored, because an inspector that hid more than the file contains would
misreport the file.

**`Ctrl-R` replays the last run** — the arguments `cof run` stashes in
`~/.config/circuitry/last-run.json`, the same ones `cof run --last` reads
(`circuitry.cli.last_run` owns that file for both). The replay goes through
the same `RunSession` the Run view launches, with the stashed orchestration,
`-e` inputs, adapter/model overrides, profile, the `scoring`/`routing`/
`decompose`/`split` overrides, and `--dry-run`; it publishes into the store, so the
tree fills in as it goes. The `-e` merge with a stashed `--state` file uses
the same `apply_inline_overrides` the CLI does, so an override lands under
`input` (not the root) when the state file is already namespaced —
otherwise it would be unreachable from `{{input.<key>}}`. Two things it will
not do:
replay a run whose `-e` values were redacted before being stashed (the literal
marker would be sent as a real value — the same refusal `cof run --last`
makes), and rewrite the stashed `--out` / `--live-state` files, because a
keypress in a browser should not overwrite an artefact on disk.

The model — the tree, the previews, the meta panel, file loading and the store
— lives in `circuitry/tui/inspector.py` and imports no Textual.

## Doctor (`5`) and Settings (`6`)

Doctor answers "can this machine run anything" in two panels.

The top panel is the preflight walk — the same `check()` call `cof doctor`
makes on every enabled (or, with no allowlist, every compiled-in) adapter, tool
plugin and configured runtime plugin. Enumerating what will be checked is
instant, so every row is on screen immediately in a `checking…` state; results
replace them as they arrive, up to `CHECK_CONCURRENCY` probes at a time. A slow
network check therefore costs you one row, never the keyboard. `Ctrl-R` re-runs
the whole walk.

Rows classify the same way the CLI does:

| State | Meaning |
| --- | --- |
| `ok` | `check()` returned ready |
| `deferred` | can only be built with a runtime-injected handler (`host_claude`) |
| `missing deps` | `check()` reported missing items |
| `error` | unknown extension, failed load, or a `check()` that raised |

Missing items are translated out of the `CheckResult` grammar into next steps:

| Item | Rendered as |
| --- | --- |
| `env:OPENAI_API_KEY` | Set the OPENAI_API_KEY environment variable, then re-run the check. |
| `binary:ffmpeg` | Install ffmpeg and make sure it is on your PATH. |
| `library:pymongo` | Install it with: pipx inject circuitry-cof "pymongo>=4.0" ([for the way that `cof` is installed](tools.md#how-to-add-a-library)) |
| `host:http://localhost:11434` | Start the service at http://localhost:11434, or point the config at a host that is up. |

The bottom panel — and the Settings view on its own — is
`resolve_effective_settings` flattened to one row per value, each tagged with
the layer it came from (`cli`, `orchestration`, `config`, `default`). `runtime`
is flattened to dotted keys so a nested credential gets its own row, and every
value goes through `circuitry.cli.redaction.redact` first, so a token renders as
`***REDACTED***` and never reaches the compositor. When the working directory
has a project config, the first row names it with its trust state — `trusted`,
or `not trusted — skipped` / `changed since trusted — skipped` with the
`cof trust` hint — so a file whose values are missing below says why.

Both screens resolve config the same way `cof doctor` does (`resolve_config`):
a *discovered* config that is missing or malformed (an unreadable
global/project file) degrades to its usual `cof run`-style warning rather
than failing, so the screen still mounts and renders. A config a caller
named explicitly — `--config` or `CIRCUITRY_CONFIG` — fails outright instead,
and that failure renders as an `Error: ...` line in the panel — the same
message `cof doctor` prints — instead of taking down the whole app (#259).

## Validate (`7`)

Type a path, press Enter. `cof check` returns at the first gate that trips,
because all it owes the shell is an exit code; this view runs each gate
independently and groups everything it finds by class:

| Class | Gate |
| --- | --- |
| Load | file unreadable, empty, or unparseable — nothing else can run |
| Schema | `orchestration.schema.json`, with the JSON pointer to the offending field |
| Allowlist | `enabled_adapters` / `enabled_tools` / `enabled_plugins` |
| Compile | `compile_orchestration` |
| Cycle | `detect_cycles` over the static `use:` graph |
| Rules | what `rules:` says must hold, and a way that breaks it — see [Rules](./rules.md) |
| Preflight | `check()` on every extension the file references, with next steps |

Gates that could not run (no config resolved, `jsonschema` absent) are named
under "Not checked:" rather than being silently counted as passing. `Ctrl-R`
re-validates the current path after you have edited the file.

Validation reads files and may probe the network, so it runs in a worker; the
view sits in a `Validating…` state until the report lands.

## Chat (`8`) — build an orchestration by talking to it

The front end for [the wizard](./wizard.md). A light seed form — name,
category, one-line goal — opens a conversation; from there every message you
send re-runs `curation/agents/wizard.yml` over the transcript so far, on a
worker thread, and paints what comes back:

| Turn output | Where it lands |
| --- | --- |
| `say` | the next bubble in the conversation |
| `yaml` | the pane on the right, under the validator's verdict |
| `done` | the save hint, once the draft is also valid |
| `warnings` | under the verdict, above the draft |

The wizard handles one turn; the host owns the loop. That host —
`circuitry.tui.wizard_host` — is deliberately free of Textual: the seed, the
transcript, the draft, the verdict and the two save paths are the same objects
[`cof wizard`](./wizard.md#driving-it-headlessly) drives from the command
line, which is what makes the flow testable without a screen.

**The pane's verdict is the file's verdict.** Every draft is put back through
`runtime_shim.validate` — the gate `cof check` runs, minus preflight — rather
than trusting the `valid` flag the wizard reports about its own work. A green
`✔ Valid` means the file that would be written passes; a red `✘ N problems`
lists the validator's own messages. What the wizard's check still warns about
after its repairs is counted beside the verdict (`✔ Valid, 1 warning`) and listed
under it; it doesn't keep you from saving. A draft that the wizard's own check
rejects isn't valid here either. Saving is gated on that verdict in
`wizard_host`, not in the screen, so there is no path from an invalid draft to
a file on disk.

| Key | Command | Action |
| --- | --- | --- |
| `Ctrl-S` | `/save [path]` | Write the draft to the path in the save box |
| `Ctrl-G` | `/library` | Save into the local library and index it |
| `Ctrl-R` | `/run` | Hand the saved file to the Run view |

A library save writes `<library>/<category>/<slug>.yml` plus an entry in that
folder's `manifest.json` — the shape `FolderSource` reads and the curation
manifest schema validates, so a saved orchestration is immediately reachable as
`cof run <category>/<slug>`. The library is the first `folder` source in
`runtime.library.sources` (see [library sources](./library-sources.md)), or
`~/.circuitry/library` when none is configured. Re-saving a name replaces its
entry rather than appending a duplicate.

"Run it now" sets `app.pending_run` and opens the Run view, which consumes the
slot on mount: it selects the saved file (adding it to the picker if the scan
never saw it) and clears `pending_run`, so returning to Run later opens clean.
The Profile view uses the same seam, additionally setting `app.pending_profile`.
Trust travels with the hand-off rather than being guessed from where the file
ended up: Chat's draft stays limited to `runtime.complexity`, `runtime.limits` and `runtime.state`
even once it is on disk, because it is still what the model just generated,
not a file you named yourself. Run that saved file with `cof run f.yml`, or
pick it from the Run view's own local-file list, and it trusts like any other
local file (see [Host settings versus orchestration documents](threat-model.md#6-host-settings-versus-orchestration-documents)).
The Profile view's hand-off keeps trusting a local file and limiting a bundled
one, as it always has.

The view never constructs an adapter. It calls a `TurnRunner` — by default
`api.run_orchestration` over whatever the config resolves — which is what makes
it adapter-agnostic, and what lets `tests/tui/test_chat_view.py` drive the real
wizard (its `validate_yaml` tool, its revision loop, its `done` gate) over a
scripted adapter, all the way to a saved file that `cof check` accepts.

## Profiles (`9`) — edit a named profile

`9` opens the profile editor: everything [`docs/profiles.md`](profiles.md)
describes, without opening the YAML.

Picking an orchestration compiles it through the validate-only path
(`compile_orchestration`) and renders the tree that comes back. A file that
does not compile says so and renders no tree — there is nothing to pick models
for. Each row is one effect, indented under its container:

| Row | What it offers |
| --- | --- |
| An effect | provider picker, model picker, free-text box, enabled toggle |
| A reflector | the same, flagged — the override reaches the subtree it plans |
| A container | the same, noting that disabling it disables everything inside |
| A condition (`if` / `while`) | rendered, pickers disabled, toggle refuses |
| An anonymous container | a structural row — it contributes no path segment |

The pickers list the adapters you have configured and every model named in
config or in the selected orchestration; `custom…` reveals a text box for
anything they do not enumerate. A model a profile already names is folded into
its picker, so reopening a profile never silently resets a field. Row paths are
the same dotted addresses the profile loader validates against
(`collect_orchestration_effect_paths`) — there is a test asserting the two
agree.

Around the tree: `adapter`/`model` run defaults, an `inputs` panel generated
from `interface.inputs` (only what you actually type is written — an untouched
optional input does not bake its default into the file), and a persistence
panel whose backend dropdown reveals exactly that backend's keys. Switching
backends drops the previous one's keys, because backends take disjoint keys and
a partial overlay would produce a chimera.

Each choice and each letter counts at once: a save has everything that you did
before it. Choosing another orchestration opens its own profile of the name that
is in the name box, if it has one. Edits that you haven't saved are lost then, so
save them first. If it has none of that name, what you have stays open.

A profile's `out:` key (the default `--out` path — see
[Named Profiles → Precedence](profiles.md#precedence)) has no picker of its
own yet; `ProfileDraft` still round-trips it, so a profile edited by hand to
set `out:` keeps it across a save.

| Key | Action |
| --- | --- |
| `Ctrl-S` | Save to `<orchestration_dir>/profiles/<name>.yml`, or for a document in the library cache to `./profiles/<name>.yml`, the one that a run takes (nothing is saved into the cache) |
| `Ctrl-D` | Duplicate under a fresh name (`fast` → `fast-copy`) |
| `Ctrl-O` | Drop every orphan override |
| `Ctrl-R` | Save if needed, then open Run pre-loaded with this profile |

Two refusals are the *engine's*, not the view's:

- **Conditions.** Toggling a conditional's `if` or a loop's `while` springs the
  switch back and prints
  `circuitry.cli.profiles.condition_target_message` verbatim — the same
  sentence `cof run --profile` would fail with. Both call the one function; a
  test asserts the two strings are equal.
- **Orphans.** A profile naming effects the orchestration no longer defines is
  *opened* rather than rejected (`parse_profile_document` skips path
  validation), and the stale keys are listed as orphan rows. `Ctrl-O` drops
  them. Saving is blocked while any remain, so the editor can never write a
  file the loader would refuse.

The dirty indicator under the buttons tracks the draft against what is on disk.
Navigating away with unsaved edits — number key, `Tab`, `q` or `Esc` — goes
through `confirm_leave` and asks first.

The editor's lists, boxes, switches and buttons don't post Textual's messages for
what somebody does to them. They tell the screen right away (`_tell`), because a
message is heard only after what comes next. What the screen itself puts into
one is wrapped in `prevent`, so it tells nobody.
`tests/tui/test_profile_view_orders.py` does random rows of steps with pauses and
without any, and both have to end the same.

Everything that is not a widget lives in `circuitry/tui/profile_edit.py`: the
effect tree, `ProfileDraft` (the working copy, and the only thing that writes a
file), the backend table, and profile discovery. What it writes is a plain
profile document — `tests/tui/test_profile_edit.py` round-trips it through the
engine's own `load_profile`, and `tests/tui/test_profile_view.py` builds "fast"
and "thorough" in the pilot and then runs one through `runtime_shim.run` to
check the toggle the editor wrote is the toggle the runtime honoured.

## Adding a view

Views are declared once, in `circuitry/tui/screens.py`:

```python
VIEWS = (
    ViewSpec(
        "library",
        "Library",
        "Browse bundled and shared orchestrations",
        "1",
        factory=_library_screen,
    ),
    ...
)
```

Registration drives the home list, the number key, the Tab cycle and the help
overlay together. To replace a placeholder, subclass `ViewScreen` (implementing
`compose_body`) and set the spec's `factory`; nothing else in the shell changes.
A view whose panes scroll on their own sets `BODY_CONTAINER = Vertical` so the
body itself does not also scroll.

The factory is a small function that imports the screen locally, which is what
keeps `screens.py` the single registry without it depending on the screens
registered in it.

Two rules the built views follow, both learned the hard way:

- Anything a view renders that came from a message — a `check()` message, a
  validator error — is rendered with `markup=False`. A schema error quoting
  `[A-Za-z_]` is not a style tag, and Textual will happily eat it.
- Slow work belongs in a `run_worker(..., thread=True)` that hands results back
  through `app.call_from_thread`, with the screen painting a per-item pending
  state up front. Set a closing flag in `on_unmount` so a result cannot be
  posted into a screen that has gone away.

## Testing

`tests/tui/conftest.py` exposes the shared harness:

- `run_app(scenario, *, app=None, size=(80, 24))` — drive a Textual pilot from
  a plain synchronous test
- `render(*, app=None, size=..., keys=(), resizes=())` — boot, press keys,
  resize, and return the frame as text
- `capture_frame(app)` — render the current frame inside a scenario
- `snapshot.assert_match(text, name)` — compare against
  `tests/tui/__snapshots__/<name>.txt`

```python
def test_number_key_opens_a_view(run_app):
    async def scenario(pilot):
        await pilot.press("2")
        await pilot.pause()
        return pilot.app.current_view().slug

    assert run_app(scenario) == "run"
```

Re-record snapshots after an intentional layout change:

```sh
CIRCUITRY_SNAPSHOT_UPDATE=1 pytest tests/tui
```

A missing snapshot fails rather than silently recording, so CI cannot pass on
an empty baseline.

Two conventions keep the view suites honest:

- Screens that read the machine (Doctor, Settings) take a
  `DiagnosticsSource`, and screens that read a file (Validate) take a
  validator callable. Tests pass a fixture instead, so an assertion is about
  the view and not about whether the CI box has ffmpeg installed.
- Snapshots are rendered from canned data for the same reason — pinning the
  layout, not the adapter registry, which would otherwise re-record every
  snapshot each time an adapter is added.

The pure data layer behind those views (`circuitry.tui.diagnostics`) imports no
Textual, so its tests live in `tests/test_tui_diagnostics.py` and run in the CI
lanes that install without the `tui` extra and skip `tests/tui` entirely.
