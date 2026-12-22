# osi — terminal UI design

*Design v1, November 2026. Every figure in this document is a frame drawn from a real run of `cof` or
`electricity`; nothing on screen is invented. Companion to `../DESIGN.md` §6.3: where the two differ, this
document is the intent and §6.3 describes what ships today. §8 lists the differences.*

Figures: `frames/<screen>--<state>--<cols>x<rows>.mock` (plain text, every state) and `.png` (the eight pages).
`gallery.html` shows the eight pages in three colour themes with keyboard navigation; `gallery-states.html`
every state and size. Regenerating them is Appendix B.

---

## 1. What osi puts on screen

`osi` launches a Circuitry orchestration, or attaches to one, and answers three questions while it runs:
**what will happen, what is happening, what happened**, with the tokens that went to and came back from the
model and the metadata around each step. Four screens look at one run; two more handle many runs.

| Key | Screen | One sentence |
| --- | --- | --- |
| `0` | **Tape** | Home. One time axis: what has happened above the Now band, what is running on it, what comes next below, with a fixed-scale token column. |
| `1` | **Signal** | The oscilloscope trace: tokens per 100 ms over the run, sent above the axis, received below, the Now sweep, the plan ahead. |
| `2` | **Flow** | The track: the run's phases left to right, the running one opened below it, a row per lane and per call. |
| `3` | **Store** | Where the tokens went: an area diagram by store (step), the largest stores, readings. |
| | **Select** | Shown when `osi` starts with no document and finds running orchestrations: pick one, or All. |
| | **All** | One full osi per running orchestration, tiled in a grid; the screen keys switch every tile at once; `u` folds them into one Combined Signal. |

### 1.1 Principles the frames follow

- **Terminal-honest.** Unicode glyphs and box drawing only, truecolour with 256- and 16-colour fallbacks, bold and dim as the only attributes that carry meaning, `NO_COLOR` respected. Nothing depends on colour alone.
- **Nothing shown that has not happened.** Rows ahead are faint and say what they *will* do; figures that are not known read `—`. The Store draws only tokens used so far.
- **One clock.** Every time on a frame comes from the same instant: the header clock, the Now band, the status line's `0.6s ago`, the ETA (that instant plus what is usually left, §3.5).
- **Fixed scales.** The token bar is `▰ = 50 t` and never rescales during a run; the single-run Signal's own axis is logarithmic and only ever grows during a run; the Combined Signal shares one fixed scale across runs. Numbers are always printed next to a bar.
- **Chrome in Title Case, data unchanged.** Panel titles, legends and key labels are Title Case; step names, values and engine text are exactly as the engine wrote them (`gate › reply`, `cats`, `cof 0.1.0`).
- **Weight rule.** Bold for the running step names, one headline figure per region, deviations, section headings, the Now rule label and the key in a key hint. Faint for what is ahead and for metadata. Everything else regular.
- **Every advertised key works.** A key in a key bar has a designed effect, and the Help overlay lists exactly the key bars' keys.

---

## 2. The screens

### 2.1 Tape (`0`)

```text
 osi  demo.yml · ochre-desert · ● Running 3.6s                                                         TAPE    12:50:50
╭─ Tape · 6 Done · 2 Running · 4 Ahead · ▰ = 50 t · Previews On ───────────╮╭─ gate › reply · Selected ────────────────╮
│                                                                          ││      Status  ✓ Done · 0.0s · 12:50:50    │
│12:50:50 ✓ tests              3.0s · sleep 3                              ││        Type  prompt · scripted-model     │
│12:50:50 ◆ gate → then        kind != ""                                  ││      Tokens  ↑348 ↓41 · 389 t            │
│12:50:50 ✓ gate › reply       ↑348 ↓41 · Thanks for the ⋯ ▰▰▰▰▰▰▰▰   389 t││       Usual  265 t +47% · median of 3    │
│             › Reply as the maintainer (kind: Bug.). Iss⋯                 ││              runs                        │
│12:50:50 ✓ iter_0 › draft     ↑118 ↓12 · Cats nap in sun⋯ ▰▰▰▱▱▱▱▱   130 t││       Share  45% of this run so far      │
│             › Write one sentence about cats.                             ││                                          │
│12:50:50 ✓ iter_1 › draft     ↑118 ↓13 · Dogs greet the ⋯ ▰▰▰▱▱▱▱▱   131 t││ ── Prompt Sent · 348 t ──────────────────│
│             › Write one sentence about dogs.                             ││ Reply as the maintainer (kind: Bug.).    │
│━━ Now 12:50:50 · 3.6s ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━││ Issue: parse_duration fails on 1h30m     │
│12:50:50 ⟳ drafts             2/2 busy · 1 queued         ▃▃       130 t/p││ with ValueError: invalid duration. 90m   │
│12:50:50   ● iter_0 › pause   0.6s · sleep 1                              ││ works.                                   │
│12:50:50   ● iter_1 › pause   0.6s · sleep 1                              ││                                          │
│         · iter_2 › draft     prompt · queued             usually 155 t   ││ ── Reply · 41 t ─────────────────────────│
│             › Write one sentence about {{topic}}.                        ││ Thanks for the report. We will look into │
│         · iter_2 › pause     tool · sleep 1 · queued                     ││ why 1h30m fails while 90m works and fix  │
│         · flaky              tool · ls /nonexistent-osi⋯                 ││                                          │
│         · summary            prompt                      usually 402 t   ││                                          │
│             › Summarize the drafts in one line.                          ││                                          │
│         ■ Run End            usually 1.3 kt · 5.1s      ETA 12:50:52     ││                                          │
│                                                                          ││                                          │
│                                                                          ││                                          │
│                                                                          ││                                          │
│──────────────────────────────────────────────────────────────────────────││                                          │
│ Totals ↑796 ↓69 · 865 t  +12% Usual  6/14 Effects  ETA 12:50:52  Cost —  ││                                          │
╰──────────────────────────────────────────────────────────────────────────╯╰──────────────────────────────────────────╯
 ✓ iter_1 › draft finished · ↑118 ↓13 · 0.6s ago
 ↑↓ Select  enter Open  tab Focus  p Previews  t Tokens  0-3 Screens                                     ? Help  q Quit
```
*`frames/tape--normal--120x30.mock` · [png](frames/tape--normal--120x30.png)*

**Anatomy, left to right.** The event clock (`12:50:50`), the status glyph, the step's own breadcrumb (its
parents, every one of them dim, down to its own name in the row's own colour), what the step did, and the token
column. A finished prompt reads `↑212 ↓3 · Bug.` (sent, received, the reply's first words); a finished tool
`3.0s · sleep 3`; a decision `gate → then` with its condition; a finished loop `3 passes · 2 wide · 0 done`; a
running loop `2 of 2 Slots Busy · 1 Pass Queued`; a running prompt the model's own phase and elapsed, `writing
12.0s · thought 25.0s` (`thinking 25.0s` while still thinking; `waiting 8.0s` before the first token; the phase
word alone, no times, when the engine sends a phase but no `phase_started_at`/`thinking_ms`), followed by its
reply's own moving tail once there is one to show, cut from the left to the row's own width. A labelled loop
pass reads its own label in place of `iter_N` (`roof › draw`, not `iter_0 › draw`); a labelled step reads its
own name followed by ` · <label>` when its label differs from its name. Unlabelled ones read exactly as before.

**Top to bottom.** `■ Run Started` with the document and engine. It is the list's own first selectable line:
`↑` from the top row, or `Home`/`g`, lands on it, and the detail pane, `Run Started · Selected`, is the run's
own -- Name (the run's own name, when it has one), File, Description (the document's own `description:`,
wrapped, when it has one), Started and Engine. Finished rows in the order they finished, each
prompt followed by one faint preview line (`› Is this issue a bug…`) of the text actually sent, when previews are
on (`p`); a still-running prompt's own preview line instead follows its reply's own tail as it grows, prefixed
`⋯ ` to mark that more is still coming (`⋯ Start at the left corner. Trace a straight line up to the peak,`).
The latest `report` line whose path sits under a running loop or `use` child shows as one `▸` caption line
above that container's own running rows (`▸ drawing the roof`), replaced by the next one and gone once the
container ends. The **Now band**, `━━ Now 12:50:50 · 3.6s ━━`, a full-width rule in the accent colour. Below it, the
Now area's own tree: every running step and every running loop, each loop's own counts in its `what` column
rather than a separate rule, its running children indented two cells per level under it. Then the rows ahead, faint, with their type first (`prompt · queued`, `tool · sleep 1 · queued`) and
`usually 155 t` in the token column when history knows the step. `■ Run End` closes the list with the usual total
and duration, and the ETA in the token column. The Now area's own middle row sits on the list's own middle row:
finished rows fill upward from it, newest closest, the oldest scrolling off the top; rows ahead fill downward, the
latest scrolling off the bottom; blank above when the past is short, blank below when the plan is short. A row
whose own node has already left the state (a finished step of a completed `use` child with `outputs:`) keeps
the text it last showed -- the reply's own first words, its own preview line -- in the list where its finish
time puts it, the same way a kept figure already does.

**Token column** (16 cells). `▰▰▰▰▱▱▱▱   215 t`: eight bar cells at a fixed 50 tokens each, then the count in
t, kt, Mt (§3.5). The largest step so far has the only bold number. A loop row shows a
sparkline of its finished passes and the per-pass average, `▃▃   130 t/p`. Pressing `t` swaps the column for
each step's deviation from its usual: `────┼▓▓▓▓  +47%`, a baseline tick with up to four cells per side at
12.5 % each, coloured by the deviation (§3.6):

```text
 osi  demo.yml · ochre-desert · ● Running 3.6s                                                         TAPE    12:50:50
╭─ Tape · 6 Done · 2 Running · 4 Ahead · vs Usual · 3 Runs · Previews On ──╮╭─ gate › reply · Selected ────────────────╮
│                                                                          ││      Status  ✓ Done · 0.0s · 12:50:50    │
│12:50:50 ✓ tests              3.0s · sleep 3                              ││        Type  prompt · scripted-model     │
│12:50:50 ◆ gate → then        kind != ""                                  ││      Tokens  ↑348 ↓41 · 389 t            │
│12:50:50 ✓ gate › reply       ↑348 ↓41 · Thanks for the ⋯ ────┼▓▓▓▓  +47% ││       Usual  265 t +47% · median of 3    │
│             › Reply as the maintainer (kind: Bug.). Iss⋯                 ││              runs                        │
│12:50:50 ✓ iter_0 › draft     ↑118 ↓12 · Cats nap in sun⋯ ───▓┼────  -16% ││       Share  45% of this run so far      │
│             › Write one sentence about cats.                             ││                                          │
│12:50:50 ✓ iter_1 › draft     ↑118 ↓13 · Dogs greet the ⋯ ───▓┼────  -14% ││ ── Prompt Sent · 348 t ──────────────────│
│             › Write one sentence about dogs.                             ││ Reply as the maintainer (kind: Bug.).    │
│━━ Now 12:50:50 · 3.6s ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━││ Issue: parse_duration fails on 1h30m     │
│12:50:50 ⟳ drafts             2/2 busy · 1 queued         ▃▃       130 t/p││ with ValueError: invalid duration. 90m   │
│12:50:50   ● iter_0 › pause   0.6s · sleep 1                              ││ works.                                   │
│12:50:50   ● iter_1 › pause   0.6s · sleep 1                              ││                                          │
│         · iter_2 › draft     prompt · queued             usually 155 t   ││ ── Reply · 41 t ─────────────────────────│
│             › Write one sentence about {{topic}}.                        ││ Thanks for the report. We will look into │
│         · iter_2 › pause     tool · sleep 1 · queued                     ││ why 1h30m fails while 90m works and fix  │
│         · flaky              tool · ls /nonexistent-osi⋯                 ││                                          │
│         · summary            prompt                      usually 402 t   ││                                          │
│             › Summarize the drafts in one line.                          ││                                          │
│         ■ Run End            usually 1.3 kt · 5.1s      ETA 12:50:52     ││                                          │
│                                                                          ││                                          │
│                                                                          ││                                          │
│                                                                          ││                                          │
│──────────────────────────────────────────────────────────────────────────││                                          │
│ Totals ↑796 ↓69 · 865 t  +12% Usual  6/14 Effects  ETA 12:50:52  Cost —  ││                                          │
╰──────────────────────────────────────────────────────────────────────────╯╰──────────────────────────────────────────╯
 ✓ iter_1 › draft finished · ↑118 ↓13 · 0.6s ago
 ↑↓ Select  enter Open  tab Focus  p Previews  t Tokens  0-3 Screens                                     ? Help  q Quit
```
*`frames/tape--usual--120x30.mock` · [png](frames/tape--usual--120x30.png)*

**Detail pane** (right, 44 columns at 120). The selected row's own `description:`, wrapped in full, ahead of
everything else when the effect has one. Title `gate › reply · Selected`: Status (`✓ Done · 0.0s · 12:50:50`),
Type, Tokens (`↑348 ↓41 · 389 t`), Usual (`265 t +47% · median of 3 runs`), Share of the run so far, a tool
step's own Command (and, once finished, Exit), then the prompt sent and the reply in full, each headed by a
titled rule carrying its own token count (`── Reply · 41 t ───`). Keys are right-aligned, two spaces before
the value; a value wraps under its own column with a hanging indent, never under the key. A step's own key
column keeps one width for its whole lifetime -- the widest key that step's own kind could ever show, not
only the ones a given draw happens to have, so a running prompt's own `First token`/`Received`/`Sent`
fields never widen or narrow it as they come and go. A tool step's own stdout/stderr here read only their
last 20 lines, with a `… n earlier lines` row above them once there were more; the full-screen step (below)
keeps the whole output. An agent's own transcript section reads `Transcript · N calls` when the read window
reaches the session's own start, else `Transcript · last N of M calls`, `M` the session's own whole total.
`Tab` moves focus between the list and this pane (the pane gets the accent border); focused, `↑↓`/`PgUp`/
`PgDn`/`Home`/`End` scroll it while the list selection stays put, and `esc` or `Tab` again gives focus back --
below 100 columns, where this pane never draws, `Tab` does nothing and isn't on the key bar either. Its own
top and bottom borders read `↑ n above` and `↓ n more` once the content overflows it; choosing another row
resets the scroll to the top. `enter` opens the step full-screen (the same content with room for the whole
prompt and reply, and a tool step's own whole stdout/stderr, nothing cut). A labelled pass or step reads its
own label in the pane's own title (`roof › draw · Selected`) the same way its row does.

**A running prompt's own pane.** Status reads the model's own phase and elapsed the row's own `what` column
does (`● Writing 1.2s · thought 3.4s`); Type, First Token, Received and Sent follow, in place of the finished
pane's Tokens/Usual/Share, for as long as the prompt is still running. Then `── Reply So Far · <n> t ──`, the
reply received so far, following its own tail as it grows, in place of the finished pane's `── Reply · <n> t
──`; then Prompt Sent, as always. An `http` tool's own row and pane read the method, the host and path --
never the query string or userinfo -- the status and the reply's own summary, the same as any other tool.

**Totals row**, pinned above the bottom border and identical on every single-run screen:
`Totals ↑796 ↓69 · 865 t  +12% Usual  6/14 Effects  ETA 12:50:52  Cost —`. Cost shows a figure once an engine
reports one (`meta.cost_usd`, `runtime.last_run.totals.cost_usd`).

**Status line** under the pane: the newest finished step, `✓ gate › reply finished · ↑348 ↓41 · 0.6s ago`.

**States.**

- *Starting* (`tape--starting`): no events yet. The head rule reads `━━ Starting · cof 0.1.0 launching · no events yet ━━`; every row is ahead with its usual cost; the detail pane shows Engine, Plan (`14 effects · 6 prompts · 5 tools`), Shape, Usual, ETA if usual, and the first step.
- *Ended* (`tape--ended`): every row above the head; the head reads `━━ Run Ended · OK · 5.1s · 12:50:52 ━━`; the handled failure (`✗ flaky  exit 1 · handled · on_error: continue`) in the warning colour; the detail pane shows Outcome, Tokens, Usual, Effects (`14 of 14 · 1 handled failure`), Decision, Largest, the handled failure's error and the run's summary value.
- *Failed* (`tape--failed`): the head reads `━━ Run Failed · 0.0s · 12:48:49 ━━` in the error colour; the failing row carries the engine's message; every unreached row reads `skipped · not reached · …`; the detail pane shows the error in full and the list of what was not reached.
- *Help* (`tape--help`): a 72×18 overlay, `Help · Tape`, listing the keys of §4 and the glyph legend; `esc` or `?` closes it.
- *Usual* (`tape--usual`): the token column after `t`, above.
- *Streaming* (`tape--streaming`): a running prompt a few seconds into its own reply, inside a labelled loop pass whose body also reports and runs a tool -- the row reads `writing 1.2s · thought 3.4s`, its own preview line follows the reply's own tail, a `▸ drawing the roof` caption sits above it, and the pass itself reads its own label (`roof › draw`) in the row, the breadcrumb and the pane's own title; the second pass, not yet started, still reads `iter_1`, having no `pass` line of its own yet.

**Sizes.** At 80×24 the detail pane is dropped and `enter` opens the details in its place; previews are off by
default. At 60×24 (a split pane) the time and info columns go too, leaving glyph, name and the token column.
Below 60×24 the too-small screen names the minimum and points at `osi --log`:

```text
 osi  demo.yml · ochre-desert · ● Running 3.6s                 TAPE    12:50:50
╭─ Tape · 6 Done · 2 Running · 4 Ahead · ▰ = 50 t ─────────────────────────────╮
│12:50:47 ✓ kind               ↑212 ↓3 · Bug.                  ▰▰▰▰▱▱▱▱   215 t│
│12:50:50 ✓ tests              3.0s · sleep 3                                  │
│12:50:50 ◆ gate → then        kind != ""                                      │
│12:50:50 ✓ gate › reply       ↑348 ↓41 · Thanks for the repo⋯ ▰▰▰▰▰▰▰▰   389 t│
│12:50:50 ✓ iter_0 › draft     ↑118 ↓12 · Cats nap in sunbeam⋯ ▰▰▰▱▱▱▱▱   130 t│
│12:50:50 ✓ iter_1 › draft     ↑118 ↓13 · Dogs greet the mail⋯ ▰▰▰▱▱▱▱▱   131 t│
│━━ Now 12:50:50 · 3.6s ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━│
│12:50:50 ⟳ drafts             2/2 busy · 1 queued             ▃▃       130 t/p│
│12:50:50   ● iter_0 › pause   0.6s · sleep 1                                  │
│12:50:50   ● iter_1 › pause   0.6s · sleep 1                                  │
│         · iter_2 › draft     prompt · queued                 usually 155 t   │
│         · iter_2 › pause     tool · sleep 1 · queued                         │
│         · flaky              tool · ls /nonexistent-osi-dem⋯                 │
│         · summary            prompt                          usually 402 t   │
│         ■ Run End            usually 1.3 kt · ETA 12:50:52                   │
│                                                                              │
│                                                                              │
│──────────────────────────────────────────────────────────────────────────────│
│ Totals ↑796 ↓69 · 865 t  +12% Usual  6/14 Effects  ETA 12:50:52  Cost —      │
╰──────────────────────────────────────────────────────────────────────────────╯
 ✓ iter_1 › draft finished · ↑118 ↓13 · 0.6s ago
 ↑↓ Select  enter Open  p Previews  t Tokens  0-3 Screens        ? Help  q Quit
```
*`frames/tape--normal--80x24.mock` · [png](frames/tape--normal--80x24.png)*

```text
 osi  demo.yml · ochre-⋯ · ● Running 3.6s  TAPE    12:50:50 
╭─ Tape · 6/14 · ▰ = 50 t ─────────────────────────────────╮
│■ Run Started                                             │
│✓ kind                                    ▰▰▰▰▱▱▱▱   215 t│
│✓ tests                                                   │
│◆ gate → then                                             │
│✓ gate › reply                            ▰▰▰▰▰▰▰▰   389 t│
│✓ iter_0 › draft                          ▰▰▰▱▱▱▱▱   130 t│
│✓ iter_1 › draft                          ▰▰▰▱▱▱▱▱   131 t│
│━━ Now 12:50:50 · 3.6s ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━│
│⟳ drafts 2/2 busy · 1 queued              ▃▃       130 t/p│
│  ● iter_0 › pause                                        │
│  ● iter_1 › pause                                        │
│· iter_2 › draft                          usually 155 t   │
│· iter_2 › pause                                          │
│· flaky                                                   │
│· summary                                 usually 402 t   │
│■ Run End                                                 │
│──────────────────────────────────────────────────────────│
│ Totals 865 t +12% · 6/14 · ETA 12:50:52                  │
╰──────────────────────────────────────────────────────────╯
 ✓ gate › reply finished · 0.6s ago
 ↑↓ Select  enter Open  t Tokens             ? Help  q Quit
```
*`frames/tape--normal--60x24.mock` · [png](frames/tape--normal--60x24.png)*

### 2.2 Signal (`1`)

```text
 osi  change · verdant-warbler · ● Running 36.1s                                                     SIGNAL    17:48:02
╭─ Signal · Input per Minute · Whole Run · 0.5s per Column · ▰ Used ▱ Still to Come ───────────────────────────────────╮
│  █ new input                           1M                                 ░░░░          ░░░░░░░                    ┃ │
│  ░ input read again from cache                                           ░░░░░░░░░░░    ░░░░░░░ ░░░░░░░░░░░░░░░░   ┃ │
│  peak  991 kt/min at 24.7s                 ▄▄▄             ░░░░░░        ░░░░░░░░░░░    ░░░░░░░ ░░░░░░░░░░░░░░░░   ┃ │
│  rate  677 kt/min so far             500k  ███▃░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░   ░░░░░░░░░░░░░░░░░░░░░░░░░░  ┃ │
│  8 running prompts not drawn yet           ████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  ░▂▂▂▂▂▂▂░▂▃▃▃▃▃▃▃▃▃▃▃▃▃▃▂░░░┃ │
│                                           █████▂▂▂▂▃▆▆▆▆▆▆▅▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▃▃▃▃▃▁  ▅███████▆████████████████▅▄▄┃ │
│                                         0 ┬───────────────────┬───────────────────┬────────────────────┬───────────┃ │
│                                           0                   10s                 20s           Now 17:48:02 · 36.1s │
│  phases                                   ├ plan ──────────────────────────────────┤├─┤├ build ────────────────────┃ │
│   PHASE                                 TOKENS SHARE        USUAL            COST  CALLS                             │
│   ✓ intake                                98 t   <1%        ~98 t   +0%  no price  1 decision                        │
│   ✓ plan                    ▰▰▰         218 kt   53%      ~224 kt   -3%     $0.20  1 agent · 7 turns                 │
│   ✓ setup                                    —                                     3 tools                           │
│ ❯ ● build                   ▰▰▰▱▱▱▱▱▱▱  193 kt   47%   of ~658 kt          ≥$0.20  7 prompts done · 8 running        │
│   ╠═ ● repo-a               ▰▰          103 kt   25%                       ≥$0.11  4 prompts done · 4 running        │
│   ╚═ ● repo-b               ▰          90.1 kt   22%                       ≥$0.09  3 prompts done · 4 running        │
│   · check                   ▱▱▱▱▱▱▱▱▱                     ~615 kt          ~$0.62  runs 10 of 10                     │
│   · fix                                                   ~147 kt          ~$0.16  runs 4 of 10                      │
│   · verify                  ▱▱▱▱                          ~268 kt          ~$0.23  runs 10 of 10                     │
│   · ship                                                   ~133 t                  runs 10 of 10                     │
│   · release                                                     —                  runs 10 of 10                     │
│   · report                                                      —                  runs 10 of 10                     │
│   Spent  1 agent 218 kt 53% $0.20 · 16 prompts 193 kt 47% ≥$0.20                                                     │
│   Ahead  ~1.3 Mt, ~$1.35 · +147 kt, +$0.16 if fix runs · ends at ~1.8 Mt, ~$1.75                                     │
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -35% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs  Cost ≥$0.40 │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 ✓ iter_3 › edit finished · ↑28.5k ↓238 · 0.4s ago
 ↑↓ Select  enter Fold  tab Calls  ←→ Scrub  +/- Zoom  n Now  0-3 Screens                                ? Help  q Quit
```
*`frames/signal--build--120x30.mock` · [png](frames/signal--build--120x30.png)*

The Signal is the spending screen. It answers three questions over the whole run: when the tokens were used, which phase
and which call used them, and what is still to come. `signal--build`, `signal--verify` and `signal--finished` are this
section's frames; `signal--normal`, `signal--long` and `signal--ended` show the trace osi draws today.

From top to bottom: the chart with the phases under it, the ledger by phase, the sums `Spent` and `Ahead`, the Totals row,
and the **Biggest Calls** pane (`signal--build--187x61`). At one terminal size the chart and Biggest Calls keep their
heights for the whole run, so nothing moves while it goes on. Each fact has one place: the run's tokens, cached input and
cost are on the Totals row, a call's turns, context and cached share in Biggest Calls, what is left in `Ahead`.

**The chart.** Input tokens per minute over the whole run, from its start to now, or to its end.
- **Columns:** the run's length divided by the chart's width, stated in the title (`0.3s per Column`). A column's height is
  the input used in its span, as a rate per minute. `█` is new input, drawn from the axis up in eighths of a cell; `░` is
  input read again from cache, stacked on it in whole cells. A column with any new input shows at least `▁`. Received
  tokens are not drawn: they are 0.6% of the fixture run's tokens, and the Totals row has them.
- **Scale:** linear, from 0 to the smallest of 1, 2, 4 and 8 times a power of ten that holds the largest column. It is
  labelled at each quarter with 16 rows, and at the top and the middle with fewer.
- **A prompt's input** is spread evenly from its start to its end. A running prompt has no exact count before its reply, so
  it is not drawn yet, and the text beside the chart counts those prompts (`8 running prompts not drawn yet`).
- **An agent's input** is drawn turn by turn, while it runs too: each turn's input over the time of that turn. That needs
  two lists the agent tool doesn't record yet (#955): when each turn started, and how much of its input came from cache. The
  frames take a turn's time from the replies in the transcript, and count what a turn's input grew over the turn before as
  new. Without a time per turn, the input is spread evenly over the agent's time; without a cached part per turn, each turn
  has the cached share of the whole call. Input whose cached part isn't known at all is drawn as new.
- **Beside it,** in the empty cells on the left: the legend, `peak` with its time (the middle of its column), and `rate`,
  the input per minute over the last minute, `so far` while the run is younger than that. An ended run has `mean` over the
  run instead.
- **The axis** has the timeline's ticks (§2.3), and `Now 17:48:02 · 36.1s` under the `┃` at its right end.
- **The phases,** under the axis: one span each, `├ build ──┤`, `│` when it is one cell long, with its name when that fits.
  The selected phase's span has the same ground as its row in the ledger.

**The ledger.** One row per phase of the run's own level (§2.3), in plan order.

| Column | Finished | Running | Waiting |
| --- | --- | --- | --- |
| bar | `▰` used | `▰` used, then `▱` up to the usual | `▱` the usual, when it did work in at least half of the runs |
| `TOKENS` | sent and received, `218 kt`; `—` when it used none | the same so far, `193 kt` | empty |
| `SHARE` | its part of the run so far, `53%`, `<1%` | the same | empty |
| `USUAL` | `~224 kt` and the deviation, `-3%` | `of ~658 kt`; once over it, the deviation too | `~615 kt`; `—` when it uses none |
| `COST` | `$0.20`; `no price` when none of its calls reported one | `≥$0.20` | its usual cost, `~$0.62` |
| `CALLS` | `1 agent · 7 turns`, `24 prompts`, `3 tools` | `7 prompts done · 8 running` | `runs 4 of 10` |

- **Bars** share one scale: a full bar is the largest phase, used or usual. It isn't the unit bar of §3.5. The deviation's
  colours are §3.6's.
- **A phase's tokens** are the sum over the prompts, agents and model decisions under it. A decision between two phases
  counts under the phase the Flow hangs it from, so `needs_plan` is `intake`'s. A running call counts what it reports so
  far, else osi's estimate.
- **The running phase is open,** with the Flow's lanes: a row per lane and a row per step in it, `edit_files 3 of 10`, each
  with its tokens, share, cost and calls. A loop whose passes are one call each is one row. A lane has no usual, because
  the history merges a loop's passes. When the phase is one call, the row below says what that call is doing, in the Flow's
  words (`agent · turn 4 · bash task order --change 14:00-16:00 · ctx 30k`, `signal--verify--187x61`).
- **Finished phases** open the same way in the rows to spare, the largest first, each whole or not at all.
- **Cost** follows §3.5's rule on every row. A phase that has a price for only a part of its tokens says so at the end of
  `CALLS`, `24 prompts · 40% unpriced`, from 1%. The fixture's unpriced tokens never reach 1%, so no frame shows it.

**Spent and Ahead.** `Spent` is what the agents and what the prompts used, with their shares and cost. `Ahead` is what is
usually left: the rest of the running phase's usual, plus the usual of each waiting phase that did work in at least half of
the runs, the ETA's rule (§3.5). A rarer phase is named after it, and the last part is where the run ends:
`~1.3 Mt, ~$1.35 · +147 kt, +$0.16 if fix runs · ends at ~1.8 Mt, ~$1.75`. An ended run has no `Ahead`.

**The usual** tokens and cost of a phase are the medians over the runs of §2.3's pool in which it did work, the lower of the
two middle ones when their number is even, as osi's other medians are. They are sums over the phase's calls in one run, each
pass counted once. With fewer than three runs in the pool, the usual, `▱`, `runs N of M` and `Ahead` are left out.

**Biggest Calls.** The calls by tokens, with `TURNS`, `CONTEXT`, `COST` and `CACHED`, the part of the input that was read
again from cache.
- An agent has a row of its own: its turns, and its context from the first turn to the last, `18k → 43k`. The prompts at the
  same step of a loop share one, `build › edit_files ×22`, with their average, `28.6 kt each`.
- Rows to spare open the shared rows, the largest first: each to its largest prompt and a count of the others
  (`+ 21 more done, 21.1 kt to 36.9 kt`), then one prompt more each in turn. Prompts that have a row in the open ledger
  don't open here.
- Calls under 1% of the run share the last row, `+ 2 more, under 1% each`.

**Where the values come from.**

| Value | Source |
| --- | --- |
| tokens, cached input, cost of a call | `meta.tokens_sent`, `tokens_received`, `tokens_cached_in`, `cost_usd`; the same keys in `meta.live` for a running agent |
| turns, context | `meta.raw.turns`, `meta.raw.turn_tokens`; the same keys in `meta.live` |
| time and cached input of each turn | **new:** `turn_started_at` and `turn_cached_tokens`, beside `turn_tokens` (#955) |
| usual tokens and cost of a phase | **new:** a sum per phase in each history record. A record keeps at most 500 steps and folds the others into `(other)`, so the sum can't be made from its steps |
| lanes, `3 of 10`, `runs N of M`, tool and target | the Flow's (§2.3) |

**What folds first.** The prompts opened in Biggest Calls, then the finished phases opened in the ledger. Below 40 rows the
Biggest Calls pane goes behind `tab`, and with it the steps inside lanes and the rule above the ledger. When the phases
still don't fit, those that never use tokens become one row, `+ 3 phases without tokens`; then the phases ahead become one
row, then the smallest finished ones. The running phase keeps its lanes. §5 has the two smaller sizes.

**Keys.** `↑↓` select a phase, a lane or a step. The selection starts on the running phase and moves on with it; on an ended
run it starts on the phase that used the most. `enter` folds or opens a phase with lanes (`Fold` in the key bar), and opens
the step when the row is a single call (`Open`). `tab` goes to Biggest Calls, where `↑↓` select a call and `enter` opens it,
and back; below 40 rows the calls take the ledger's place. `←→` move a cursor along the chart: the label under the axis then
gives that column's time and input per minute in place of `Now`. `+/-` zoom through ten steps, `50 ms, 100 ms, 200 ms,
500 ms, 1 s, 2 s, 5 s, 10 s, 30 s, 1 min` per column. The screen opens on the whole run; `+` from there goes to the coarsest
step whose window is shorter than the run, and `-` from a step whose next one would hold the whole run goes back to it. The
title says which it is (`Whole Run`). `Home` moves the cursor to the run's start. `n` and `End` go back to now, and to
following the running phase. No frame shows a zoomed or scrubbed chart, or Biggest Calls in the ledger's place.

### 2.3 Flow (`2`)

```text
 osi  change · verdant-warbler · ● Running 36.1s                                                       FLOW    17:48:02
╭─ Flow · 20/50 · ▰ = 500 t · Following ───────────────────────────────────────────────────────────────────────────────╮
│ run                              ▾ Now 17:48:02 · 36.1s                                                              │
│ ✓ intake ── ✓ plan ── ✓ setup ── ● build ── · check ── · fix        ── · verify ── · ship ── · release ── · report   │
│ 0.4s        20.4s     1.5s       13.9s      ~24s       ~17s            ~30s        <1s       <1s          <1s        │
│             218 kt               of ~46s               runs 4 of 10                                                  │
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
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -35% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs  Cost —      │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ Pass 1 · pass 1 · Selected ───────────────────────────────╮╭─ Story · Decisions and Failures ───────────────────────╮
│ Status   ● Running  edit_files · 9.7s · slot 1             ││ 17:47:46 ◆ reuse_checkout → else                       │
│ Plan_files✓ Done  ↑29.9k (23.6 kt cached) ↓162 · 30.1 kt  -││ 17:47:48 ⟳ repos · 2 passes · 2 wide                   │
│ Edit_files⟳ pass 4 of 10                                   ││ 17:47:51 ◆ clean_first → else                          │
│                                                            ││ 17:47:51 ⟳ iter_1 › edit_files · 12 passes · 4 wide    │
│                                                            ││ 17:47:51 ◆ clean_first → then                          │
│                                                            ││ 17:47:52 ⟳ iter_0 › edit_files · 10 passes · 4 wide    │
╰────────────────────────────────────────────────────────────╯╰────────────────────────────────────────────────────────╯
 ✓ iter_3 › edit finished · ↑28.5k ↓238 · 0.4s ago
 ←→ Scroll  ↑↓ Lane  enter In  esc Out  [/] Pass  f Follow  t Timeline  0-3 Screens                      ? Help  q Quit
```
*`frames/flow--build--120x30.mock` · [png](frames/flow--build--120x30.png)*

The run's phases sit on one track, and the running phase opens below it. `flow--build`, `flow--check`, `flow--verify`
and `flow--timeline` are this section's frames; `flow--normal`, `flow--folded`, `flow--nested` and `flow--parallel` show
the rail and the sideways band osi draws today.

**The level.** While following, the Flow stays at the run's own level, however deep the work is. `enter` on a
phase or a row goes into that container, `esc` goes one level out. A level gone into by hand is drawn the same
way: its own steps on the track, its running step opened below. Only the run's own level has `■ Start` and
`■ End`. The breadcrumb above the track reads `run` there; further in it names every loop, with its progress, and
every other container on the way down (`run › rounds 2 of ≤3 › items 2 of 3`), and is cut from the left with `⋯`.

**The track.** A phase is a step of the level shown, in plan order, `finally:` included. An `if` whose branches hold
nothing but `report`s is not a phase: it is a decision under the phase before it (under the first phase when none
comes before). Any other `if` is a phase. A station is its glyph and whole name, never cut, as wide as the widest of
its three lines, and ` ── ` joins it to the next (muted for the past, the accent colour into the running phase, faint
ahead). When the stations don't fit on one row, `■ Start` and `■ End` go first (`flow--build--120x30`; `--187x61` has
room for both). If they still don't fit, the track wraps before the first station that runs over, and each row of it
keeps its own two lines below. `▾ Now 17:48:02 · 36.1s` sits above the running station; it shares the breadcrumb's
row when decisions are folded away (below).

**Under each phase**, two lines:

| Phase | First line | Second line |
| --- | --- | --- |
| finished | the time it took, `46.9s` | its tokens, `692 kt`; empty when it used none |
| running | its time so far, `13.9s` | `of ~46s`, its usual time |
| waiting | its usual time, `~17s` | `runs 4 of 10` when it did work in fewer than all of them |

A phase's time, here, in its usual time and in the ETA, is its wall time: from its start to its end, or to now while it
runs. It is not the time its calls were busy, which adds up calls that ran side by side.

A `use` phase has no tokens of its own, in the state or in the history: its figure is the sum over the calls under
it, sent and received.

**Usual times** come from osi's run history, from the pool of §3.5: the newest 20 successful runs of the document at this
path, across its versions. *M* is the pool's size, 10 in the fixture.
- A phase **did work** in a run when any step under it ran. An `if`, a loop, any other container and a `report` don't
  count as such a step: they also run when there is nothing to do. A phase that is a single prompt or tool did work when
  it ran. *N* is the number of runs in the pool in which the phase did work.
- The **usual time** is the median of the phase's time over those *N* runs only, and the range is their shortest and
  longest. In the fixture `fix` did work in 4 runs of 10, about 17 s each time; the other six took a few
  milliseconds and would pull a plain median to zero.
- *M* has to be at least three (§3.5). Below that the usual time, `of`, `runs N of M` and the range are left out.
  With *N* = 0 the station reads `runs 0 of 10` and no time.
- A history record keeps at most 500 steps and folds the others into `(other)`, so the record has to say for each
  phase whether it did work. In a record that doesn't, the steps it holds decide.
- A usual time is rounded: `<1s`, whole seconds below a minute (`~24s`), whole minutes below an hour (`~31m`), then
  `~1h26m`.

**Decisions under their phase.** A finished phase hangs its decisions from its station with `└`. First come its
failed steps, `✗ coverage failed`, in the warning colour when the failure was handled, and its warnings, `▲` and the
message of a `report` with `level: warning`. Then come the `if`s that took `else`, by name (`◆ clean_first → else`,
`×2` for the same one twice), and last a count of the rest, `+1 routine`. Routine is exactly the `if`s that took
`then`. A failure or a warning is never counted away. Hangers share a row when they don't touch; one further down
keeps a `│` up to its station (`flow--check--187x61`). When these rows would leave a running call without a row
of its own, all of them fold away. The Story pane keeps every one, and the running phase's own are not on the track.

**The running phase, opened.** A rule under the track, notched `┴` at the phase's station, names the phase, what runs
side by side in it and how many calls are running: `╶─ build  ⟳ repos · 2 at once · 8 running ──┴──╴`. A phase that
is one loop or one `dynamic` names it there and its lanes follow directly. Below the rule there is a row per lane and
a row per call at every level, joined by `╠═`, `╚═` and `║` (`flow--check--187x61`: three branches, two of them with
a row per repository and its calls). Parallel sections open downward everywhere; there is no sideways band.

- A **lane** is a branch, or a pass of a tree loop by its label, else its item, else `pass N`. Its row is glyph, name,
  time and its own steps in plan order: `✓ plan_files ─ ● edit_files 3 of 10 ─ · compile ─ · test`, the count being
  finished passes of all. Of its `if`s, only one that took `else` shows (`◆ clean_first → else`). A lane that holds
  nothing but parallel lanes says how many run at once instead (`⟳ 2 at once`). A sequential loop is one row, `⟳`,
  its name and `pass 2 of 3`, opened to the running pass only.
- A **call** is a prompt or a tool. Its row is glyph, name, time and what it is doing. The name is the pass's label
  when the call is the pass's only step, `label › step` when it isn't, else the step's own name.
- Names, times and the doing column start in the same cell on every row, at every depth: the name column ends 48 cells
  in at 187 columns and 42 at 120 and 80. A name that doesn't fit is cut with `⋯`.
- **Order:** lanes in plan order. Calls: running (plan order), then finished and failed (latest first), then waiting
  (plan order). The waiting passes of a loop whose list isn't known yet have no rows.
- **Room:** every lane keeps its row, and every running call has a row while there is room. The rows to spare then go
  round the innermost lanes in turn, one each, starting with the one that has the most running calls, ties in lane
  order, and show finished, then waiting calls. What a lane doesn't show is one last row, `+ 3 more done · 2 waiting`;
  when one call is left over, it takes that row itself. In `flow--check--187x61` one row is to spare after the running
  calls, and it goes to `repo-a` under `inspect`, the first of the two lanes with three of them.
- **Too little room** for the running calls: the lane showing the most calls gives up one at a time, ties in lane order,
  and its last row counts those first (`+ 1 more running · 3 more done · 3 waiting`, `flow--build--120x30`).

**What a call is doing**, by kind:

| Kind | Running | Finished | Waiting |
| --- | --- | --- | --- |
| prompt | `prompt · thinking 2.0s`, then `prompt · writing · 210 t` | `prompt · 28.8 kt`, sent and received | `prompt` |
| tool | `tool · rules loaded`, the last line it printed; its command when it has printed none | its last line, else `exit 0`; failed: `exit 1` | `tool · task`, its command's name |
| agent | `agent · turn 4 · bash task order --change 14:00-16:00 · ctx 30k` | `agent · 8 turns · 273 kt` | `agent` |

A running call's values are its own `meta.live`: a prompt's `phase`, `phase_started_at` and `thinking_ms` (timed as in
§3.4) and `tokens_received`, or `tokens_received_estimate` until the exact count is there; a tool's `stdout_tail`, else
`stderr_tail`, last line that isn't blank. The command is `meta.params_rendered`; a finished tool's line comes from
`meta.stdout`. An engine or adapter that sends no live fields leaves the kind alone, `prompt`.

A running agent's text is `turn N · <tool> <target> · ctx <N>k`. The turn is `meta.live.turns`, the tool's name
`meta.live.current_tool.name`, and the context `meta.live.context_tokens`, rounded to the nearest thousand; without
`context_tokens` the `ctx` part is left out. `current_tool` has no target: that is the target of the last tool call
opened and not yet closed in the agent's transcript, which osi already reads for the agent's pane. With no readable
transcript the tool's name stands alone (`turn 4 · bash · ctx 30k`), and between two tool calls that part is left out. A
finished agent's turns are `meta.raw.turns`.

**One agent running alone.** When the only running call is an agent, its own row says which one it is,
`agent · <engine> · <model>` from `meta.live.engine` and `meta.live.model` (`agent · pi · staged/verifier`), and the
rows below it say what it is at (`flow--verify--187x61`):
- `doing`: the text above, turn, tool with its target, and context, then its tool calls by tool
  (`4 tool calls: 3 bash, 1 read`, from `meta.live`);
- `said`: its last words;
- `calls`: its last eight tool calls, latest first, each with glyph, clock, time, tool and target.

`said` and `calls` come from its transcript; without one they are left out. The pane below shows the same fields when
that agent is the selected item, and then these rows are left out here. While following, the running agent is the
selected item; the frame has another item selected and follow off.

Below them, the `ahead` table: a row for each waiting phase with its usual time, its range, `runs N of M` (always, here)
and its `description:`, cut at the edge. It gives up rows from its end before the agent's rows give up any. Any other
single running call has the table right below its row.

**ETA.** The Totals row's ETA is every screen's (§3.3, §3.5): a clock time, then each rarer phase still ahead. In
`flow--build--187x61` the clock reads 17:48:02. `build` has 31.7 s of its usual 45.6 s left, and `check`, `verify`,
`ship`, `release` and `report` add 55.2 s, which makes 17:49:29. `fix` did work in 4 runs of 10, fewer than half, so it
is named after the time: `ETA 17:49:29, +17s if fix runs (4 of 10)`.

**Timeline (`t`).** `flow--timeline--187x61`. The same run against time; `t` again goes back to the stations.
- **Scale:** the run from its start to now, or to its end, over the whole width right of the names, linear; the first
  row states it (`1.1s per column`). Ticks are the smallest of 1, 2, 5, 10, 15, 30 s, 1, 2, 5, 10, 15, 30 min, 1, 2 h
  that puts them at least twelve cells apart.
- **Phases:** each has a line of its own, always: glyph, name, time, and, when calls overlapped in it, how many ran
  at once at the most and how many rows are shown for them (`8 at once · 9 rows`). On its `─` span, `◆` marks a
  decision, `✗` a failure and `▲` a warning, at the moment it happened. The words of "Decisions under their phase" stand
  beside the span, on the right, or on the left when the right has no room. A waiting phase has no span.
- **Calls:** a phase in which calls overlapped has its calls packed into rows below its line. Cells decide, not times. A
  bar starts in the cell its call starts in and leaves the cell before the one its call ends in blank; it is at least
  one cell long. In order of their start, each call takes the first row where it starts at least one blank cell after
  that row's last bar ends. So calls that run back to back share a row, except after a call too short to leave that
  blank, and there can be more rows than calls at once (`build` in the frame). The row is named after its longest call,
  with the call's lane in front (`repo-b ui/orders/list.ts 11.4s`). A bar is green, in the warning colour for a handled
  failure and in the error colour for any other. A bar with room for it carries its call's name and time, else the last
  part of the name.
- **Folding:** when the rows don't fit, the ones with the least time under bars go first, over all phases, and the
  phase's line counts the rows shown: `check` in the frame packs into 13 rows, four of them are folded away, and its
  line reads `11 at once · 9 rows`.

**Selection and the panes below.** While following, the first running row below the rule is selected: a lane, or the
only running call. A selected call has its step's pane, starting with the step's own `description:`; a selected lane has
the pass pane (`Pass 1 · Selected`: Status, one line per step, Produced); `■ Start` has the run's own pane, the same
fields as the Tape's `Run Started`; `■ End` is never selected. The pane's title is what names the selection: the rows
above carry no mark. The **Story** pane is the run's decisions and failures as a short log (`■ run started · change`,
`◆ reuse_checkout → else`, `⟳ repos · 2 passes · 2 wide`); a sequential loop's line says nothing about its width.

**Keys.** While osi follows a running run, `←→` scroll the rows sideways and turn follow off (`Scroll` in the key
bar); once the run has ended, or with follow off, they select a station (`Select`), both as osi does today. `↑↓`
select a row below the rule, a lane or a call (`Lane`). `enter` goes into a container or opens a call full screen,
`esc` goes one level out and selects what it came from, `[`/`]` show the previous and next pass of a sequential loop,
and `f` follows again, at the run's own level. `t` goes to the timeline (`t Timeline`) and from there back to the
stations (`t Stations`). On the timeline `←→` follow the same rule, scrolling while osi follows a running run and
selecting a phase once the run has ended or follow is off, and `↑↓` select a call (`↑↓ Call`). There is no `+/-`: it
opened and folded the lanes of a band.

**At 120×30** (`flow--build--120x30`) and **80×24** (`flow--build--80x24`), §5 says what folds.

### 2.4 Store (`3`)

```text
 osi  change · verdant-warbler · ● Running 36.1s                                                      STORE    17:48:02
╭─ Store · 21 Values · 1 File · 0 Calls Out · Following ───────────────────────────────────────────────────────────────╮
│ ╶─ State · 21 values · 5.7 kB ────────────────────────╴ │ ⋯ › edit_files › src/orders/mapper.cs › edit               │
│     KEY                                 WRITTEN    SIZE │                                                            │
│   ▸ input + 3 finished phases          17:47:48  1.1 kB │ By       prompt · staged/writer · 28.8 kt                  │
│   ● build                                        4.7 kB │ Written  17:48:01 · 0.4s ago · took 9.3s                   │
│     ● repo-a                                     2.5 kB │ Holds    text · 479 B                                      │
│         plan_files                     17:47:51   949 B │ Refer    {{prime.build.repos.iter_0.edit_files.iter_3      │
│       ◆ clean_first                    9.7s ago   104 B │          .edit.value}}                                     │
│           clean                        9.7s ago    23 B │          a later step can use it once build has finished   │
│       ● edit_files                               1.4 kB │                                                            │
│ ❯         src/orders/mapper.cs         0.4s ago   479 B │ ╶─ Value ────────────────────────────────────────────────╴ │
│           src/orders/repository.cs     2.0s ago   483 B │ Changed mapper to carry the delivery window. Step 1: the   │
│           src/orders/window.cs         2.2s ago   479 B │ window is a start and an end in the shop's own time zone.  │
│         + 4 running · 3 waiting                         │ Step 2: an order without a window keeps the path it has    │
│     ● repo-b                                     2.2 kB │ today, so nothing that exists changes. Step 3: a window    │
│         plan_files                     17:47:51  1.1 kB │ that has already begun is refused with the message the     │
│       ◆ clean_first                    17:47:51    50 B │ plan gives. Step 4: the value is passed on as it is, never │
│       ● edit_files                                966 B │ parsed twice. Step 5: the names follow the ones next to    │
│           ui/cart/window_picker.ts     0.4s ago   486 B │ them in this folder. Step 6: callers that don't know about │
│           ui/cart/summary.ts           1.6s ago   480 B │ windows need no change.                                    │
│         + 4 running · 6 waiting                         │                                                            │
│                                                         │                                                            │
│                                                         │                                                            │
│   Files 1 · plan.md   Calls Out none                    │                                                            │
│─────────────────────────────────────────────────────────┴────────────────────────────────────────────────────────────│
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -35% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs  Cost ≥$0.40 │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 ✓ iter_3 › edit finished · ↑28.5k ↓238 · 0.4s ago
 ↑↓ Select  enter Open  tab Value  y Copy Reference  f Follow  0-3 Screens                               ? Help  q Quit
```
*`frames/store--build--120x30.mock` · [png](frames/store--build--120x30.png)*

The Store is the run's data store: what each step has stored, which files the run wrote and which services it called. Where
the tokens went is the Signal's (§2.2). `store--build`, `store--verify` and `store--ended` are this section's frames;
`store--normal` shows the area diagram osi draws today.

The list is on the left and the selected entry on the right, so the list stays still while values of any length are read.
The list has three sections, **State**, **Files** and **Calls Out**; the last two stay at the bottom. The title counts them:
`Store · 21 Values · 1 File · 0 Calls Out · Following`.

**State** is a tree by phase and step with the columns `KEY`, `WRITTEN`, `SIZE` and `VALUE`.
- **Order:** the run's `input` first, then the phases in plan order, with the decisions between them. A phase not reached has
  no row: it has stored nothing, and the Flow shows it.
- **Names:** a pass is named by its label, else its item (`src/orders/mapper.cs`). A container that holds one thing shares a
  row with it (`intake › brief`).
- **Open and folded:** the running phase is open, down to its lanes. A finished one is one row: how many values it holds,
  their size, the last time one was written, and what they are (`33 values · repo-a, repo-b`). A failure inside doesn't open
  it: the row says `✗ 1 failed`, and so does each container down to the failed step (`store--verify--187x61`, opened by
  hand).
- **A running loop** lists its values newest first, a finished one in plan order. Its calls still at work are one quiet row,
  `+ 4 running · 3 waiting`.
- **Glyphs** mark exceptions only: `●` running, `✗` failed, `◆` a decision, `▸` folded and `▾` opened. A stored value is a
  finished one, so it has none. A running agent's row reads `nothing stored yet` and what the agent is doing.
- **`WRITTEN`** is a clock time; for ten seconds after the write it is an age in the accent colour, `0.4s ago`.
- **`VALUE`** is one line: a text's first sentence, the last line of a tool's output, a JSON value as osi sums it up on its
  other screens (`10 items`). A failed step shows its error.
- **Decisions are values.** They are stored and a document can refer to them, so each has a row, `→ then` or `→ else`. Not
  counted: a loop's own record (its passes and why it stopped), shown on the right when the loop's row is selected, and a
  container's own value.

**The selected entry.** Its path, then:

| Line | Holds |
| --- | --- |
| `By` | what wrote it: `prompt · staged/writer · 28.8 kt`, `shell · task coverage repo-b`, `agent · staged/planner`, `decision` |
| `Written` | clock, age, how long the step took; `Failed` for a failed step |
| `Holds` | its type and size: `text · 479 B`, `JSON list, 10 items · 949 B` |
| `Refer` | the reference a document uses for it, `{{prime.build.repos.iter_0.plan_files.value}}`; `{{input.<name>}}` for an input, `.meta.error` for a failed step |

The reference is never cut: a long one breaks at a dot onto a second line. While the phase runs, a line below it says from
when a later step can use it (`a later step can use it once build has finished`). When a `use` child declares `outputs:`, a
later step sees only those, so once it has ended the tree holds them alone, under `{{prime.<phase>.value}}`.

Below a rule comes the value, whole: text wrapped, JSON indented by two, with whatever fits on one line kept on one. The
keys of an object are in alphabetical order, as osi's parser gives them. A value longer than the pane ends in
`+ 5 more lines · tab, then ↓`. A failed step has its error there.

**Files** are the files the agents wrote or edited, with the time and the step (`edited by fix › fix_findings`). `SIZE` reads
`—` until the lines changed in each file are recorded. One quiet line under them says what the list can't hold:
`shell commands can write files osi doesn't see`.

**Calls Out** are the steps that called an HTTP service, a database or an MCP server, with the method and address, time, size
and status, `✗` for a failed one, and the request and the reply on the right. The fixture has none, and the section says so:
`the plan has no HTTP, database or service step`.

**Where the values come from.**

| Value | Source |
| --- | --- |
| keys, values, decisions, errors | the state: each node's `value` and `meta.error`; `state.input` |
| written, took | `meta.completed_at`, `meta.created_at` |
| size | **new:** osi counts the bytes, a text as it is and anything else as JSON |
| names of passes | `meta.pass_labels`; else the item the pass was given |
| by | `meta.prompt_type`, `meta.model`, `meta.provider`, `meta.params_rendered` |
| files | the `write` and `edit` calls in the agents' transcripts |
| lines changed in each file | **new:** an agent's `meta.raw` has only the totals of its session (`files_changed`, `lines_added`, `lines_removed`) |
| calls out | the steps whose provider is HTTP, a database or MCP |

**What folds first.** The `VALUE` column, then the finished phases into one row (`▸ input + 3 finished phases`) and Files and
Calls Out into another (`Files 1 · plan.md   Calls Out none`), which leaves the quiet line out. Then the lanes the cursor
isn't in, and what the cursor's own lane stored before its running step. §5 has the two smaller sizes.

**Keys.** While osi follows, the cursor stands on the newest value and the right side shows it. `↑↓` select an entry and turn
following off; `f` follows again, and an ended run doesn't offer it. `enter` opens or folds a group, and opens a value's
step. `tab` goes into the value, where `↑↓`, `PgUp` and `PgDn` scroll it, and `tab` or `esc` goes back. `y` copies the
reference. `/` searches: the list keeps the entries whose key or value matches, with the groups they are in, and `esc` ends
it. `/` is in Help only, and so is `y` at 80 columns.

### 2.5 Select

```text
 osi  Select · ● 6 Running                                                                           SELECT    15:51:58









                       ╭─ Running Orchestrations · 6 ───────────────────────────────────────────╮
                       │   ● All                          6 runs · tiled                        │
                       │ ❯ ● triage.yml     icy-geyser    config-triage.json                cof │
                       │   ● triage.yml     oaken-poplar  config-triage-b.json              cof │
                       │   ● digest.yml     shallow-wren  config-digest.json                cof │
                       │   ● review.yml     ochre-condor  config-review.json                cof │
                       │   ● summarize.yml  new-lagoon    config-summarize.json     electricity │
                       │   ● classify.yml   crimson-fern  config-classify.json      electricity │
                       ╰────────────────────────────────────────────────────────────────────────╯









 4 on cof · 2 on electricity · refreshing every 2s
 ↑↓ Select  enter Open                                                                                   ? Help  q Quit
```
*`frames/select--normal--120x30.mock` · [png](frames/select--normal--120x30.png)*

`osi` with no document looks for running orchestrations (§7.2). With exactly one it attaches straight away.
With more it shows this list: `All` first (`6 runs · tiled`), then one row per run with the document, its
own name (§3.1), its config file in muted text and the engine. `enter` opens osi on that run; `esc` from
the run comes back here.
The status line says what the screen is doing: `4 on cof · 2 on electricity · refreshing every 2s`.

With nothing running, the screen says where it looked and lists recent finished runs to open read-only, with
the three ways to start one:

```text
 osi  Select · ◌ Nothing Running                             SELECT    14:14:14
╭─ No Running Orchestrations ──────────────────────────────────────────────────╮
│ Looked registry · process scan · live state in cwd                           │
│ Found  0 running                                                             │
│                                                                              │
│ Recent Runs · open read-only                                                 │
│      DOC      NAME          CONFIG         STARTED   TOOK  TOKENS OUTCOME    │
│  ❯ ✓ demo.yml placid-wren   config-h3.json 14:14:09  5.0s  1.3 kt ok · 1 hand│
│    ✓ demo.yml opal-harrier  config-h2.json 14:14:03  5.1s  1.4 kt ok · 1 hand│
│    ✓ demo.yml marshy-elk    config-h1.json 14:13:57  5.0s  1.3 kt ok · 1 hand│
│    ✓ demo.yml ochre-desert  config.json    12:50:47  5.1s  1.4 kt ok · 1 hand│
│    ✗ demo.yml square-jay    config.json    12:48:49  0.0s   215 t failed · te│
│                                                                              │
│ Start One                                                                    │
│ osi demo.yml config.json      run a document and attach                      │
│ osi watch ./run                attach to a run directory                     │
│ osi --engine electricity …     run on the Rust engine                        │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
╰──────────────────────────────────────────────────────────────────────────────╯
 nothing running · refreshing every 2s
 ↑↓ Select  enter Open                                           ? Help  q Quit
```
*`frames/select--empty--80x24.mock` · [png](frames/select--empty--80x24.png)*

Recent Runs keeps each row's own name (§3.1), derived from the same run id the record carries, next to its
document, in a column only as wide as the longest name on the table; at 80 columns OUTCOME still has no room
for the whole of a handled failure's own text, so that is what clips at the border.

### 2.6 All

![All · Tape](frames/all--tape--180x48.png)

**The grid.** One full osi per running orchestration. Columns are as many 56-cell tiles as fit the width, rows as
many as the runs need, then fewer columns when that leaves fewer empty cells (six runs at 180×48 make 3 × 2; four
make 2 × 2; three make one row). A tile is at least 56×20. Each tile has its own header band, `triage.yml
icy-geyser config-triage.json · ● 2.2s   cof` (the name, §3.1, right after the document); the config gives
way first when the band is too narrow for all three. Each tile also has its own panel and its own Totals row.

**One screen for every tile.** `0`–`3` switch the screen of every tile at once, so `1` turns the wall into
Signal tiles on one shared scale. Arrows move the focus (the focused tile has the accent border and the
selected row); `enter` opens the focused run full-screen and `esc` returns to the grid; `esc` from the grid
returns to Select. The header reads `osi  All · ● 6 Running · 2.8s`; the status line shows the newest finished
step across every run, `✓ classify.yml · iter_3 › store finished · 0.8s ago`.

**Tape tiles** keep the Tape's order: Run Started, the finished rows (the oldest fold into `… n earlier`),
the Now band, the running rows, the slots rule when a loop runs, the rows ahead (folding into `… n more`), Run
End. **Signal tiles** are the trace with a fifteen-row chart, two finished-step labels and a Now pane whose
title carries the slots.

![All · Signal](frames/all--signal--180x48.png)

**Combined Signal (`u`).** Every run on one trace, stacked by run in the run's colour, with one legend row per
run under the axis carrying the document and name (§3.1), its finished prompts and its running step at Now.
Totals across runs with Peak, Rate and Quiet; a Per Run table with the same document and name in its own RUN
column, then config, engine, what is running now, tokens, share and progress, with a cursor so `enter` opens
that run; Readings. `esc` returns to the tiles.

![All · Combined Signal](frames/all--combined-signal--180x48.png)

---

## 3. The language every screen shares

### 3.1 Header band

`osi  <where> · <name> · <status>` on the left; the screen chip and the clock on the right. *Where* is the
run's own name when it has one (`streaming`: the document's own `name:`, rendered at run start, or `--label`),
else the document's file name (`demo.yml`); `Select` or `All` off a single run. *Status* is `● Running 3.6s`, `✓ Ended 5.1s`, `✗ Failed 0.0s`, `◌ Starting
0.0s`, `● 6 Running`, `◌ Nothing Running`. The chip is the screen's name in capitals on the secondary accent:
`TAPE`, `SIGNAL`, `FLOW`, `STORE`, `SELECT`, `ALL · TAPE`, `ALL · COMBINED SIGNAL`. The band sits on the inset
background.

**The name.** Every run gets a short, memorable name (`amber-falcon`), two words from fixed adjective and
noun lists, hashed from its own run id (FNV-1a 64) so the same run reads the same name on every screen,
including its own entry in Recent Runs once it has ended. It shows right after the run's own name or the
document: in the header
band above, in Select's running list and Recent Runs, in the plain listing of bare `osi` without a terminal,
in the All screen's tile bands, and in the Combined Signal's legend and Per Run table. A run with no name
yet (`run_start` hasn't arrived) shows none; two runs that land on the same name on one screen both add the
first four hex digits of their own id (`amber-falcon·0299`). Where the name tells two runs of the same
document apart, it replaces the parent-directory tie-break of §7.2; the parent directory stays only for a run
with no name yet.

Wherever the name sits in a column of its own (Select's running list and Recent Runs), that column is as
wide as the longest name actually on screen, never a fixed width. At 60-99 columns, once that and every
other field no longer all fit, the config gives way first (cut with `⋯`), then the document. A run's own
header band, short of room, gives up the generated name first (cut with `⋯`, or dropped outright with its
`· ` under four cells), then cuts the run's own name at its end with `⋯`; a file name is never cut there, and
the clock on the right is never clipped. `--glance`'s one line shows the run's own name in the document's place
too, never the generated name, and cuts a long name at its end with `…` where it would keep a file name's
tail. In the All screen's own tile band the config is still what gives way first, since
the name there is never cut.

### 3.2 Status line and key bar

The status line is one line under the body: the newest finished step with its tokens and age on every screen that
watches a run (including All); on Select, what the screen is doing. It never carries key instructions. The key
bar is the last line: keys in the accent colour, labels in Title Case, `? Help  q Quit` at the right.

### 3.3 Totals row

Pinned above the bottom border of the main pane on every screen, never dependent on the selection:
`Totals ↑796 ↓69 · 865 t  +12% Usual  6/14 Effects  ETA 12:50:52  Cost —`. The total is the pane's one bold figure;
the deviation is coloured by §3.6. The ETA is one figure on every screen (§3.5): a clock time, followed by each rarer
phase still ahead, `ETA 17:49:29, +17s if fix runs (4 of 10)`. Several are separated by commas, in plan order:
`ETA 17:49:29, +17s if fix runs (4 of 10), +3s if notify runs (2 of 10)`. When the row is too narrow, the counts in
brackets go first, then the `if` parts one at a time, the last one first. An ended run shows its end time. Tiles use the
same order. The Combined Signal adds `across 6 runs`, Peak, Rate and Quiet.

### 3.4 Rows and the Now band

A row is glyph, name, what it did or will do, token column. Finished prompts: `↑212 ↓3 · Bug.`; finished
tools: `3.0s · sleep 3`; running: `0.6s · sleep 1`; ahead: the type first, `prompt`, `tool · sleep 1 ·
queued`, `if`, `loop · 3 passes`; skipped: `skipped · not reached · prompt`. Loop passes are named `iter_0 ›
draft`; a nested step `gate › reply`; every parent segment and `›` is dim, the step's own name in the row's
colour. A loop's own `pass` line (or a late attach's own `meta.pass_labels`) names a pass instead: `roof ›
draft`, not `iter_0 › draft`; a step's own `start` line or `meta.label` names it the same way, appended as
` · <label>` when the label differs from the step's own name. A label read off an event line is kept once its
own node has left the state, the same as a kept row's own text (below). The Now band is `━━ Now 12:50:50 · 3.6s ━━`; below it, the Now area is a tree of what is running --
every running loop's own row reads `2 of 2 Slots Busy · 1 Pass Queued` in its own `what` column instead of a
separate rule, and its running children sit indented two cells per level under it, never above the band. The
head rule changes with the run:
`Run Ended · OK · 5.1s · 12:50:52`, `Run Failed · 0.0s · 12:48:49`, `Starting · cof 0.1.0 launching · no events yet`.

A running prompt's own `what` column reads the model's own phase and elapsed instead, from the engine's own
`meta.live.phase`/`phase_started_at`/`thinking_ms` (never osi's own clock): `waiting 8.0s` before the first
token; `thinking 25.0s` while still thinking (`thinking_ms` plus the time since `phase_started_at`); `writing
12.0s · thought 25.0s` once writing (`phase_started_at` to now, then the thinking stretch that came before it,
dropped when there was none); the phase word alone, no times, when an older engine sends `phase` without the
two timing keys. "Now" is the run's own observed clock, never the wall clock still ticking on a replayed or
ended run. Its own preview line, once previews are on, follows the tail of `meta.live.text_tail` instead of
the text sent, cut from the left to the row's own width and prefixed `⋯ ` to mark that more is still coming;
whitespace runs and newlines in the tail collapse to one space each. The latest `report` line under a running
loop or `use` child shows as one `▸` caption line above that container's own running rows, replaced the moment
a later one arrives and gone once the container itself ends. An `http` tool's own row and pane read the
method, the host and path (never the query string or userinfo), the status and the reply's own summary. A row
whose own node has left the state (a step of a completed `use` child with `outputs:`) keeps the text it last
showed -- the reply's own first words, its own preview line, and for its own pane, the opening and closing
lines of the prompt sent and the reply, a few hundred characters each -- never the whole text; the pane says
the full text left the state with the `use` child. While a run is still going, a kept row sits in the finished
list where its own finish time puts it, like every other row.

### 3.5 Tokens

- **Counts with their unit** use one formatter: below 1,000 the count is exact (`215 t`); from 1,000 it shows one
  decimal below 100 of its unit and none from 100, scaling through `kt`, `Mt`, `Gt` and `Tt` (`1.9 kt`, `18.0 kt`,
  `142 kt`, `35.4 Mt`, `1.2 Gt`, `1.0 Tt`), carrying into the next unit on rounding (`999,960` -> `1.0 Mt`).
- **Unit bar.** `▰ = 50 t`, eight cells, so a bar is full at 400 tokens; the count is always printed, `215 t`,
  `1.9 kt`. The legend states the unit in every panel title that has bars. The unit is a constant per run, shown
  in the title; deriving it from history (the smallest of 10, 20, 50, 100, 200, 500 that keeps the usual largest
  step inside eight cells) is an open decision (§9).
- **Arrows carry no unit**, scaling with the same rounding and a one-letter suffix instead: `↑212 ↓3`,
  `↑1.2k ↓56`, `↑35.4M ↓203k`, `↑1.2G ↓98.8k` is sent and received; the total carries the full unit (`t`/`kt`/...).
- **Loop rows** show a sparkline of finished passes and the per-pass average, `130 t/p`, scaling the same way
  (`5.2 kt/p`).
- **Usual** is the median over a pool of the document's runs in history, per step and for the whole run:
  `usually 155 t` on rows ahead, `+47%` next to a finished step, `+12% Usual` in the totals. The pool is the newest 20
  successful runs of the same document path (`history.rs`), across the document's versions; the whole run's own figures
  use the pool's runs of the same version. Three runs are enough to show it; with fewer, `usually` and the deviation are
  absent and the ETA reads `—` (`ETA — · no history yet` on Run End).
- **ETA** is a clock time, on every screen the same: now, plus what is left of the running phase's usual time (nothing
  once it is over it), plus the usual time of every waiting phase that did work in at least half of the pool's runs. A
  phase is a step of the run's own level; its usual time and "did work" are §2.3's. When several phases run at once, the
  largest remainder counts. A phase with no usual time adds nothing, and when no phase has one the ETA reads `—`. A
  waiting phase that did work in fewer than half of the runs, but in at least one, is named after the time on the Totals
  row, `+17s if fix runs (4 of 10)`; anywhere else the ETA is the time alone.
- **Cost** is the sum of what the calls report, `meta.cost_usd`, and `meta.live.cost_usd` for a running agent. It reads
  `Cost ≥$0.40` while a call is still running and `Cost $1.91` once every call has reported. When finished calls that
  reported no price used 1% of the run's tokens or more, their share follows, `Cost ≥$1.91 · 12% unpriced`, and the `≥`
  stays after the run has ended; below 1% neither shows. It is `—` while no call has reported a price.
- **The single-run Signal's axis is linear**, input tokens per minute from 0 to a round top (§2.2). The Signal osi draws
  today has a logarithmic one. A tile and the Combined Signal keep the old fixed, linear axis (sent at
  the smallest of 300, 600, 1,200, 2,400… that holds 1.5 × the usual largest step, received likewise from
  40; without history the axis starts at 600/80 and doubles once when exceeded, never sliding); the
  Combined Signal picks one round top for the largest stacked column and shares it.

### 3.6 Deviation colours

| Deviation from usual | Colour | Weight |
| --- | --- | --- |
| ≥ +50 % | `status.error` | bold |
| ≥ +25 % | `status.warning` | bold |
| 0 % to +25 % | `fg.default` | bold in the totals, regular in rows |
| below usual | `accent.primary` | bold |
| no history | `fg.faint`, `—` | |

### 3.7 Glyphs

| Glyph | Meaning | Colour |
| --- | --- | --- |
| `✓` | done | `status.success` |
| `✗` | failed; a handled failure (`on_error: continue`) | `status.error`; `status.warning` when handled |
| `●` | running | `accent.primary`, bold |
| `·` | ahead, queued, skipped | `fg.faint` |
| `◆` | decision (`if`) | `accent.secondary` |
| `⟳` | loop | `accent.secondary` |
| `■` | run start, run end | `fg.muted` |
| `◌` | starting, nothing running | `fg.muted` |
| `❯` | the cursor row | `accent.primary` |
| `▰ ▱` | token bar, filled and empty | `accent.primary`, `fg.faint` |
| `█ ░` | the Signal's chart: new input, input read again from cache | `accent.primary`, `fg.faint` |
| `▸ ▾` | a folded and an opened group in the Store | `fg.faint` |
| `━` | the Now band and head rules | by run state |
| `┃` | the Now sweep on a trace | `accent.primary` |
| `›` | path separator in step names; a preview line | as the text |

### 3.8 Numbers, times and truncation

Tokens scaled through `t`/`kt`/`Mt`/`Gt`/`Tt` (§3.5); durations `3.0s`, `5.1s`; ages `0.6s ago`; clocks
`12:50:50` in local time, the same instant on the whole frame; percentages `+47%`, `-16%`, `45%`. Text that does
not fit is cut with `⋯`, never wrapped in a row; panel titles are shortened before they overflow (the
single-run Signal's drops `0.3s per Column` at 80 columns; a tile's and the Combined Signal's end in `· Fixed Scale`).
Counts in chrome are `6 Done · 2 Running · 4 Ahead` and `6/14 Effects`.

---

## 4. Keys and navigation

| Where | Keys |
| --- | --- |
| Everywhere | `0`–`3` Screens (Tape, Signal, Flow, Store) · `T` Colour theme · `?` Help · `q` Quit, confirms while a run is live · `c` Cancel the run, confirms (listed in Help) · `esc` closes the help, or goes back to where the screen was opened from |
| Tape | `↑↓` Select (`↑` from the top row reaches `■ Run Started`) · `enter` Open the step · `tab` Focus the detail pane (`↑↓`/`PgUp`/`PgDn`/`Home`/`End` scroll it, `esc` or `tab` again gives focus back; below 100 columns, where the pane never draws, neither does this key) · `p` Previews on or off · `t` Tokens: units or vs usual |
| Signal | `↑↓` Select a phase, a lane or a step · `enter` Fold or open a phase with lanes, Open the step of a single call · `tab` Biggest Calls, and back · `←→` Scrub · `+/-` Zoom (50 ms to 1 min per column, or the whole run) · `Home` Cursor to the run's start · `End`/`n` Now, and follow the running phase |
| Flow | `←→` Scroll while osi follows a running run, Select a station (a phase on the timeline) once it has ended or follow is off (on the run's own level, `←` from the first station selects `■ Start`; `■ End` is never selected) · `↑↓` Lane: a row below the track, a lane or a call; on the timeline Call (in the key bar from 100 columns) · `enter` In · `esc` Out · `[/]` Pass · `f` Follow · `t` Timeline, then `t` Stations to go back |
| Store | `↑↓` Select, and stop following · `enter` Open or fold a group, Open a value's step · `tab` Into the value to scroll it, and back · `y` Copy the reference · `f` Follow the newest value, while the run goes on · `/` Search keys and values (in Help) |
| Select | `↑↓` Select · `enter` Open the run, or All |
| All | `0`–`3` Screens on every tile · `←→↑↓` Focus · `enter` Open the focused run · `u` Combined Signal · `esc` Select |
| Combined Signal | `←→` Scrub · `n` Now · `↑↓` Select a run · `enter` Open it · `esc` Tiles |

**Navigation.** `osi doc.yml` opens the run on Tape. `osi` alone opens Select (or attaches when one run is
live, or shows the empty Select). Select → a run → `esc` → Select. Select → All → `enter` on a tile → that run →
`esc` → All → `esc` → Select. `?` opens the help over the current screen, showing its keys and a Key of the symbols, lines and colours
it draws. `q` asks for confirmation while a run is live
and quits at once otherwise. Below 80 columns only the Tape is offered, so its key bar drops `0-3`.

**Keys the shipped TUI binds that the frames do not show** (`crates/oscilloscope/src/keys.rs`): `j`/`k`,
`PageUp`/`PageDown`, `Home`/`End`, `g`/`G` keep working as movement aliases on the Tape's own list (`Home`/`g`
land on `■ Run Started`; also
binding its own detail pane, once `tab` has given it focus) and belong in Help; on the Signal, `Home`/`End`
are its own keys instead (the row above), never the Tape's list jump. `/` filter and `e` errors-only act on the
Tape's rows and belong in Help; `/` also searches the Store (§2.4). `t` cycles the theme today; the design uses `t` for the Tape's token column
and the Flow's timeline, so theme cycling moves to `T`. `s` (state tree) and `l` (log) swapped panes on the shipped Flow; this design has
no such panes, so they go, as does `z` (the Flow folds what doesn't fit by itself) and `v`. Besides the Tape,
`tab` has a second part to go to on the Signal (Biggest Calls) and the Store (the value); the Flow has one list with a
cursor.

---

## 5. Sizes

| Size | What shows |
| --- | --- |
| 120×30 and up | The primary layout: main pane with its detail or Readings pane beside or below it. |
| Flow at 120×30 | Keeps the track with its two lines, a row for every lane and the most rows for running calls. Folds: `■ Start` and `■ End`; the decisions; `▾ Now` onto the breadcrumb's row; calls past the pane into `+ N more` rows; the ETA's counts in brackets. A lane's steps are cut at the edge. |
| 100–119 columns | The same layout; long titles and labels shorten. |
| 80–99 columns | One pane: the Tape without its detail pane (`enter` opens details in place), the Signal, Flow and Store as in their own rows below. |
| Flow at 80×24 | The track folds to one row: a glyph per phase, the running one's place, name, time and usual time (`✓✓✓●······ 4/10 build 13.9s of ~46s`). What is ahead folds to one row, `ahead  check ~24s · fix ~17s in 4 of 10 · verify ~30s · ship <1s · 2 more`. The decisions, `▾ Now` and the ETA's `if` part are left out, and the key bar's `↑↓` and `0-3`; a lane shows its running step only. The running calls keep the most rows. |
| Signal at 120×30 | The chart has 6 rows in place of 16. Folds: the Biggest Calls pane, behind `tab`; the steps inside lanes; the rule above the ledger, whose key moves into the title (`▰ Used ▱ Still to Come`); the ETA's counts in brackets. |
| Signal at 80×24 | The chart has 4 rows. Phases that never use tokens are one row, `+ 3 phases without tokens`. Left out: the phases under the axis, `Spent`, `Effects`, the cached part and the ETA's `if` part on the Totals row. `USUAL` shows a finished phase's deviation alone, `CALLS` one count. |
| Store at 120×30 | List and value stay side by side. Folds: the `VALUE` column; the finished phases into one row; Files and Calls Out into one row. |
| Store at 80×24 | The value moves below the list, under its name and its reference; the other lines about it and the sections' rules go. Folds as at 120×30, but `VALUE` stays; also the lanes the cursor isn't in, and what its own lane stored before the running step. The key bar leaves out `y`. |
| 60–79 columns | Tape only, without the time and info columns; `0-3` are not offered. |
| rows 24–29 | Fewer preview rows; the Flow's Story pane is the first to go. |
| below 60×24 | The too-small screen: the minimum and `osi --log`. |
| All | Tiles at least 56×20; columns = as many as fit, rows = ⌈n ÷ columns⌉, rebalanced to fewer empty cells when the height allows. Six runs want 180×48; three fit 180×24. With more tiles than fit the grid shows the first page and `… n more`. |

The shipped thresholds (`tui.rs`: two-column 80×20, three-pane Flow 100×30, Cost chart 100×30) stay as the
code's breakpoints; the design adds the 60-column Tape and the 56×20 tile.

---

## 6. Colour

Widgets name a role; a theme resolves it. The roles are the tui-design token set; the values below are
Catppuccin Mocha, the theme the frames were rendered in, and the right column is the field in
`crates/oscilloscope/src/theme.rs` that carries the role today, or *new* when none does.
`theme-catppuccin-mocha.rs` beside this document is a generated ratatui palette for every token; the same
script (`export_theme.py <theme> --target ratatui`) produces the other shipped themes (Dracula, Nord, Solarized,
Gruvbox, Latte, Tokyo Night, One Dark all have token files).

| Role | Mocha | Used for | `theme.rs` today |
| --- | --- | --- | --- |
| `bg.base` | `#1e1e2e` | panes | `background` |
| `bg.inset` | `#181825` | header and key bar bands, container tiles in the area diagram osi draws today | *new* (`inset`) |
| `bg.surface` | `#313244` | leaf tiles in that diagram, overlays | *new* (`surface`) |
| `fg.default` | `#cdd6f4` | body text | `text` |
| `fg.muted` | `#a6adc8` | what a step did, labels, the ■ glyph | *new* (`muted`) |
| `fg.faint` | `#7f849c` | rows ahead, clocks, metadata, empty bar cells | `dim` |
| `fg.title` | `#cdd6f4` bold | panel titles, `Totals`, section headings | `text` + bold |
| `fg.on-accent` | `#1e1e2e` | text on the chip and on status fills | `on_accent` |
| `border.default` | `#6c7086` | borders, the totals rule, the axis | `border` |
| `border.focus` | `#b4befe` | the focused pane | `border_focused` |
| `accent.primary` | `#89b4fa` | running, the Now band and sweep, token bars, sent tokens, keys, cursor | `status_running`, `token_in`, *new* (`accent`) |
| `accent.secondary` | `#cba6f7` | decisions, loops, the screen chip, sparklines | *new* (`accent_secondary`) |
| `selection.bg` / `.fg` | `#3b3d4f` / `#cdd6f4` | the cursor row | *new* |
| `status.success` | `#a6e3a1` | done, received tokens | `status_done`, `token_out` |
| `status.warning` | `#f9e2af` | handled failures, +25 % deviations | `status_failed_handled`, `warning` |
| `status.error` | `#f38ba8` | failures, +50 % deviations | `status_failed`, `error` |
| `status.info` | `#94e2d5` | a run's colour in the Combined Signal | *new* |
| `statusbar.bg` / `.fg` | `#181825` / `#bac2de` | the header and key bar | *new* |
| `keyhint.key` / `.desc` | `#89b4fa` / `#cdd6f4` | key bars and the help overlay | *new* |

Two changes from the shipped palette: **running is the primary accent**, not the yellow most palettes give
`status_running`, so yellow is free to mean warning; and **pending, queued and skipped share `fg.faint`**, so
`status_pending`/`status_skipped` collapse into one. `status_cancelled`/`status_aborted` keep the error colour
with their own words. The update highlight (`highlight`) and the scope icon traces (`icon_trace_*`) are not
in the frames, which are stills; §9 decides where the icon goes.

Degradation: 256 colours by nearest index over 16–255; 16 colours by each theme's `ansi16` map (the token files
carry one); no colour at all leaves bold, dim and the glyphs, which is why every state has a glyph and a word.

---

## 7. Data the screens need

### 7.1 Per run

| Datum | Screens | Source today | Gap |
| --- | --- | --- | --- |
| Plan: effects in order, types, loop sizes and width, `if` branches | all | the compiled plan (`plan.rs`) | none |
| Step start, end, ok, duration | all | `--events` `start`/`end`, live state `created_at`/`completed_at` | none |
| Loop dispatch: passes and concurrency | Tape slots rule, Flow lanes, Signal | `--events` `dispatch` (`branches`, `concurrency`); electricity loop `meta.progress` | none |
| Decision taken | Tape, Flow, Story | `meta.branch` | none |
| Tokens sent and received per finished prompt | all | `meta.tokens_sent`, `meta.tokens_received` | none |
| Prompt text and reply | Tape previews and detail | `meta.prompt_sent`, `value` | **written only when the prompt finishes**; the running row's preview needs `prompt_sent` at dispatch, or in the `start` event |
| Token progress while a prompt streams | Signal (received grows live), Tape running row | the in-flight estimate (`render::token_bar_in_flight_line`) | **no streamed count**: a `progress` event or `meta.live.tokens_received` updated as chunks arrive |
| Handled failure | Tape, Store | `end` with `ok:false` on a step while the run goes on; `meta.error`, `exit_code` | none |
| Run outcome, error | Tape head, Select recent runs | `run_end` `ok`/`error` | none |
| Cost | Totals, Signal | `meta.cost_usd`, `meta.live.cost_usd`, `runtime.last_run.totals.cost_usd` | a call may report none: `unpriced` (§3.5) |
| Time and cached input of each agent turn | Signal | none; `turn_tokens` has each turn's input only | **`turn_started_at` and `turn_cached_tokens`** in `meta.raw` and `meta.live` (#955) |
| Usual tokens and cost of a phase | Signal | run history, per step | **a sum per phase in each record**, each pass counted once; a record's steps are capped (§2.2) |
| Stored values: size, reference | Store | each node's `value` and path in the state; `state.input` | osi counts the bytes |
| Files the run wrote | Store | the `write` and `edit` calls in the agents' transcripts | **no lines changed per file**; files written by shell commands are not seen |
| Calls out | Store | steps whose provider is HTTP, a database or MCP | none |
| Usual tokens and time per step; usual total and wall time | Tape, Signal, totals, ETA | run history (`history.rs` records `tokens_sent`/`tokens_received` and timing per step) | a median-of-tokens query beside the p50/p90 times; whether a phase did work (§2.3); the ETA from the phases' usual times (§3.5) in place of the whole run's (#649) |
| Engine, version, pid | header, Run Started, Select | `run_start` (`engine`, `pid`, `orchestration`) | none |
| Config file | Select, All headers, Per Run | known to osi when it launched the run | **not in `run_start`**: add `config`; the registry below carries it for attached runs |

### 7.2 Finding running orchestrations (Select, All)

Three sources, most trusted first; the Select screen's status line says which found what.

1. **Run registry.** When osi launches or attaches to a run it writes one small file,
   `${XDG_RUNTIME_DIR:-~/.local/state}/osi/runs/<run_id>.json`, and removes it when the run ends. An entry whose
   `pid` is dead is pruned on read. Engines need no change for this; an engine that writes its own entry at
   `run_start` would make runs started without osi visible too.

   ```json
   {"run_id": "5a322658-de27-4de5-b956-5ac689d10b8b",
    "orchestration": "/Users/k/triage.yml", "config": "/Users/k/config-triage.json",
    "engine": "cof 0.1.0", "pid": 976, "launcher": "osi 0.1.0",
    "run_dir": "/Users/k/run6-triage",
    "events": "/Users/k/run6-triage/events.jsonl", "live_state": "/Users/k/run6-triage/state.live.json",
    "started_at": "2026-11-08T23:51:56.384Z"}
   ```

2. **Process scan.** `cof run …` and `electricity …` processes with `--events`/`--live-state` arguments give
   the paths and the pid; the document and config come from their arguments.
3. **Live state in the working directory.** A `state.live.json` modified in the last ten seconds under the
   current directory is a run, with its document unknown until its events are read.

A run whose live state has gone quiet but whose pid is alive is still running: a long tool step looks exactly
like that. The list refreshes every two seconds while Select is open.

---

## 8. From the shipped TUI to this design

| | Shipped (`DESIGN.md` §6.3, §6.3a–d) | This design |
| --- | --- | --- |
| Screens | `0` Overview (phase strip, now pane, time, flow and cost cards), `1` Time, `2` Flow (indented tree, selected and story panes), `3` Cost (treemap, largest stores) | `0` Tape, `1` Signal, `2` Flow as a track with the running phase opened below it, `3` Store; plus Select and All |
| Header line | scope trace, document, ♥, state, elapsed, clock, ETA | `osi  demo.yml · ● Running 3.6s`, chip, clock; the ETA, effects and tokens live in the Totals row |
| Where the overview's cards went | header and overview | Tape (now pane, phase order), Totals row (effects, tokens, cost, ETA), Flow's Story pane (decisions, failures), beside the Signal's chart (peak, rate) |
| Layout splits | golden section 62/38 | main pane 62–64 % wide; detail or Readings beside, Now or Story below |
| Sizes | 100×30 three panes, 80×20 two, below that one column | §5: 120×30 primary, 80 one pane, 60 Tape only, 56×20 tiles |
| Token figure | token bar with totals and the in-flight line | a fixed-scale bar per step and the `t` deviation column; the in-flight line becomes the Now pane's content |
| Keys | §4's second paragraph | §4's table; `t` moves from theme to tokens, theme cycling to `T` |
| Attach | `osi watch <dir>` | kept; plus Select on a bare `osi` and the registry |

The render model stays `oscilloscope-core`'s: `render.rs` rows and header, `screens.rs` screens, `flow.rs`,
`treemap.rs`, `time.rs` feed the new screens; only `tui.rs` draws. The `.mock` frames in `frames/` are
plain-text goldens for the new screens at their sizes once the widgets exist.

---

## 9. Open decisions

1. **The scope icon.** The shipped header starts with the animated braille trace (issue #535); the frames start
   with the `osi` word. Proposal: the trace takes the word's cells while animation is on and the word returns
   under `--no-animation`.
2. **Token unit from history.** Keep `▰ = 50 t` for every document, or derive the unit from the usual largest
   step (§3.5) so bars rarely saturate (every review step saturates at 50 in the All frames).
3. **Lanes beyond three.** Settled by §2.3: parallel sections open downward, a row per lane however many there are, and
   what doesn't fit is counted in the lane's last row. There is no band and no key to open one.
4. **Preview rows.** On by default at 120×30 (as in the frames) or on for the selected row only, which keeps
   the Tape denser on long runs.
5. **Run colours in the Combined Signal.** Six runs needed six colours and the frames borrowed status hues
   for four of them. A categorical set from each theme's extra hues (Mocha pink, peach, sapphire, flamingo)
   keeps status hues for status.
6. **More tiles than fit.** Paging (`… n more`) versus shrinking tiles to their header and Totals.
7. **Where `osi watch` runs show up.** As Select rows like any other (they have a registry entry once watched).

---

## Appendix A — Frames

| Frame | Shows |
| --- | --- |
| `tape--normal--120x30` | the home screen, `demo/run2` frozen at 3.6 s, `gate › reply` selected, previews on |
| `tape--usual--120x30` | the same moment after `t`: the deviation column |
| `tape--normal--80x24` | one pane, previews off |
| `tape--normal--60x24` | the split-pane tape: glyph, name, tokens |
| `tape--starting--120x30` | before the first event |
| `tape--ended--120x30` | `demo/run2` at run end: 14 of 14, one handled failure |
| `tape--failed--120x30` | `demo/run`: `sleep` not in the shell allowlist |
| `tape--help--120x30` | the help overlay |
| `tape--toosmall--60x16` | the too-small screen |
| `tape--streaming--187x61`, `--120x30`, `--80x24` | `design/fixtures/streaming`: a running prompt streaming its reply inside a labelled loop pass, a report caption above it |
| `signal--normal--120x30`, `--80x24` | the trace at 3.6 s |
| `signal--long--187x61`, `--120x30`, `--80x24` | `design/fixtures/long`: a dozen prompts (50 to 19,500 t) and sleep tools in one loop of four passes, the run strip 232 s in |
| `signal--ended--187x61` | the same run after it ended |
| `signal--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: input per minute over the run, the ledger by phase with `build` open, the biggest calls |
| `signal--verify--187x61` | the same run in `verify`: one agent running alone, `build` opened in the rows to spare |
| `signal--finished--187x61` | the same run after it ended: no `Ahead`, the cost without `≥` |
| `flow--normal--120x30`, `--80x24` | the rail following the drafts loop, the drafts band open |
| `flow--folded--120x30` | the rail with the drafts band folded |
| `flow--nested--187x61`, `--120x30`, `--80x24` | `design/fixtures/levels`: a `while` loop of `use` children, each an `each` loop of three items, at the level of one item's own pass |
| `flow--parallel--187x61`, `--120x30`, `--80x24` | the same run at its four-wide tree `dynamic`, the band open (folded at `--80x24`) |
| `flow--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: ten phases on one track, `build` opened below it, two repositories with their files four at a time |
| `flow--check--187x61` | the same run in `check`: three branches, two of them with a row per repository and its calls |
| `flow--verify--187x61` | the same run in `verify`: one agent running alone, and the `ahead` table |
| `flow--timeline--187x61` | the same run after it ended, against time (`t`) |
| `store--normal--120x30`, `--80x24` | tokens by store at 3.6 s |
| `store--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: the values stored by phase and step, the newest one whole beside them; below them at `--80x24` |
| `store--verify--187x61` | the same run in `verify`: `check` opened down to its failed step, with its error |
| `store--ended--187x61` | the same run after it ended: a JSON list whole |
| `select--normal--120x30`, `--80x24` | six running orchestrations |
| `select--empty--80x24` | nothing running; the project's five finished demo runs |
| `all--tape--180x48` | six tiles, 3 × 2, on Tape |
| `all--signal--180x48` | the same six on Signal |
| `all--combined-signal--180x48` | every run on one trace |

Naming: `<screen>--<state>--<cols>x<rows>`. Screen is the key map's word; state is `normal` or the named state;
hyphens join words inside a slot. TUI Studio documents use `osi-<frame>.tui`.

## Appendix B — Where the frames come from

The mockups live in `~/Projects/osi-spike/design` and are regenerated by `sh build_final.sh`, which runs the four
builders (`concepts_final.py` the Tape, `views.py` Signal and Store, `views2.py` Flow and the Tape states,
`views3.py` Select and All), copies the eight pages into `final/osi/`, converts every frame to a TUI Studio
document and builds both galleries. Builders draw with the tui-design skill's mockkit and lint clean (0 errors,
0 warnings). Data:

- `demo/run2`: one good run of `demo.yml` on cof, frozen at 3.62 s for the single-run frames; `demo/run`: the
  failed run; `demo/hist/run-h1..3`: three history runs whose per-step medians are "usual".
- `demo/multi/snap6`: six orchestrations (`triage.yml` twice with two configs, `digest.yml`, `review.yml`,
  `summarize.yml`, `classify.yml`) launched together by `demo/multi/launch6.sh`, four on cof and two on
  electricity, snapshotted 2.8 s after launch; `manifest.json` is what osi knew at launch and stands in for the
  registry of §7.2.

The Tape won a five-judge bracket of ten concepts (`design/bracket/REPORT.md`): three Claude models and two
local models judged plain-text frames under neutral labels; the tape beat the instruments concept 4–1 in the
final. Its flaws noted there, slot numbers in rows, truncated snippets and swelling with wide loops, shaped
the slots rule, the preview rows and the lane folding.
