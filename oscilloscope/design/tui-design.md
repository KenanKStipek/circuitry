# osi — terminal UI design

*Design v1, November 2026. Every figure in this document is a frame drawn from a real run of `cof` or
`electricity`; nothing on screen is invented. Companion to `../DESIGN.md` §6.3: where the two differ, this
document is the intent and §6.3 describes what ships today. §8 lists the differences.*

Figures: `frames/<screen>--<state>--<cols>x<rows>.mock` (plain text, every state) and `.png` (the same frames).
`gallery.html` shows the pages in three colour themes with keyboard navigation; `gallery-states.html`
every state and size. Neither gallery has the Flow: its frames are in `frames/` alone. Regenerating them is
Appendix B.

---

## 1. What osi puts on screen

`osi` launches a Circuitry orchestration, or attaches to one, and answers three questions while it runs:
**what will happen, what is happening, what happened**, with the tokens that went to and came back from the
model and the metadata around each step. Four screens look at one run; a fifth, Runs, holds several.
`osi doc.yml` opens the run on its Flow; `osi` alone opens Runs, even when only one run is going.

| Key | Screen | One sentence |
| --- | --- | --- |
| `0` | **Tape** | The record of the whole run: a row per phase, the steps that took the time and the failures under it, then what runs now and one line of what is ahead. |
| `1` | **Signal** | Where the tokens and the money go: input per minute over the whole run, a ledger by phase, the biggest calls. |
| `2` | **Flow** | Home. The track: the run's phases left to right, the running one opened below it, a row per lane and per call. |
| `3` | **Store** | What the run has stored: its values by phase and step, the files it wrote, its calls out. |
| | **Runs** | Shown when `osi` starts with no document: every run a block with its phases, its calls and its ETA, finished runs until they are dismissed, earlier ones below; `t` puts them on one clock. |

### 1.1 Principles the frames follow

- **Terminal-honest.** Unicode glyphs and box drawing only, truecolour with 256- and 16-colour fallbacks, bold and dim as the only attributes that carry meaning, `NO_COLOR` respected. Nothing depends on colour alone.
- **Nothing shown that has not happened.** Rows ahead are faint and say what they *will* do; figures that are not known read `—`.
- **One clock.** Every time on a frame comes from the same instant: the header clock, the Now band, the status line's `0.6s ago`, the ETA (that instant plus what is usually left, §3.5).
- **Fixed scales.** The Signal's axis is linear from 0 to a round top (§2.2); on the Runs clock every run's input is on
  one scale. Numbers are always printed next to a bar.
- **Chrome in Title Case, data unchanged.** Panel titles, legends and key labels are Title Case; step names, values and engine text are exactly as the engine wrote them (`gate › reply`, `cats`, `cof 0.1.0`).
- **Weight rule.** Bold for the running step names, one headline figure per region, deviations, section headings, the Now rule label and the key in a key hint. Faint for what is ahead and for metadata. Everything else regular.
- **Every advertised key works.** A key in a key bar has a designed effect, and the Help overlay lists exactly the key bars' keys.

---

## 2. The screens

### 2.1 Tape (`0`)

```text
 osi  change · verdant-warbler · ● Running 36.1s                                                       TAPE    17:48:02
╭─ Tape · Phase 4 of 10 · 8 Running ───────────────────────────────────────╮╭─ build › ⋯ › edit · Selected ────────────╮
│ started    step                                  time    tokens     cost ││      Status  ● Thinking 0.2s             │
│ 17:47:25 ✓ intake  + 3 steps · longest 0.4s      0.4s      98 t        — ││        Type  prompt · staged/writer      │
│ 17:47:26 ✓ plan  + 1 more                       20.4s    218 kt    $0.20 ││ First token  after 0.2s                  │
│ 17:47:26   ✓ write_plan                         20.3s    218 kt    $0.20 ││    Received  ≈1 t                        │
│ 17:47:46 ✓ setup  + 3 steps · longest 0.6s       1.5s                    ││        Sent  ≈20 t                       │
│ 17:47:48 ● build  + 3 more · longest 0.4s       13.9s    193 kt   ≥$0.20 ││       Usual  27.4 kt · median of 10 runs │
│ 17:47:48   ✓ repo-a › plan_files                 3.8s   30.1 kt    $0.03 ││                                          │
│ 17:47:48   ✓ repo-b › plan_files                 3.8s   32.5 kt    $0.03 ││ ── Prompt Sent ──────────────────────────│
│ 17:47:51   ✓ repo-b › ui/cart/summary.ts         8.5s   25.8 kt    $0.03 ││ Edit ui/orders/status.ts in repo-b.      │
│ 17:47:51   ✓ repo-b › ui/cart/window_picker.ts   9.7s   31.2 kt    $0.03 ││ Carry the delivery window through        │
│ 17:47:52   ✓ repo-a › src/orders/repository.cs   7.7s   21.1 kt    $0.03 ││ status.                                  │
│ 17:47:52   ✓ repo-a › src/orders/window.cs       7.5s   22.6 kt    $0.03 ││                                          │
│ 17:47:52   ✓ repo-a › src/orders/mapper.cs       9.3s   28.8 kt    $0.03 ││                                          │
│━━ Now 17:48:02 · 36.1s · build · 8 running ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━││                                          │
│ 17:47:51 ● repo-b › ui/cart/controller.ts       10.1s   writing · 246 t  ││                                          │
│ 17:47:51 ● repo-b › ui/orders/list.ts           10.1s   writing · 228 t  ││                                          │
│ 17:47:52 ● repo-a › src/orders/guard.cs          9.7s   writing · 210 t  ││                                          │
│ 17:47:59 ● repo-a › ⋯/orders_controller.cs       2.2s   thinking 2.0s    ││                                          │
│ 17:48:00 ● repo-a › src/api/contracts/order.cs   2.0s   thinking 1.8s    ││                                          │
│ 17:48:00 ● repo-b › ui/orders/detail.ts          1.6s   thinking 1.4s    ││                                          │
│ 17:48:01 ● repo-b › ui/orders/status.ts          0.4s   thinking 0.2s    ││                                          │
│ 17:48:01 ● repo-a › src/shared/clock.cs          0.4s   thinking 0.1s    ││                                          │
│ ahead    check ~24s · fix ~17s in 4 of 10 · verify ~30s · 3 more         ││                                          │
│──────────────────────────────────────────────────────────────────────────││                                          │
│ Totals ≈↑408k ↓3.4k · 411 kt  -2% Usual  ETA 17:49:29  Cost ≥$0.40       ││                                          │
╰──────────────────────────────────────────────────────────────────────────╯╰──────────────────────────────────────────╯
 ✓ build › repo-a › edit_files › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago
 ↑↓ Select  enter Open  tab Focus  p Previews  t Usual  f Follow  0-3 Screens                            ? Help  q Quit
```
*`frames/tape--build--120x30.mock` · [png](frames/tape--build--120x30.png)*

The Tape is the record of the whole run: every phase that has started, the steps in it that took the time, and
everything that failed. Where the run is and what comes next is the Flow's job; the Tape keeps a few rows for them.
`tape--build`, `tape--verify` and `tape--ended--187x61` are this section's frames. The older ones (`tape--normal`,
`tape--usual`, `tape--starting`, `tape--ended--120x30`, `tape--failed`, `tape--help`, `tape--streaming`) show the Tape
osi draws today.

**Top to bottom:** the column heads, the record, the `━━ Now` rule, one row per running call, one `ahead` line, the
Totals row (§3.3). The panel title says where the run is, `Tape · Phase 4 of 10 · 8 Running`, and at the end
`Tape · 10 Phases · 1 Handled Failure`.

**Columns.** `started`, `step`, `time`, `tokens`, `cost` and, on a terminal of 150 columns or more, `result`. Numbers
are right-aligned and there is no token bar. Among the step rows shown, the longest time, the most tokens and the
highest cost are bold. A row without tokens leaves tokens and cost empty; the cost follows §3.3, so a row with tokens
and no price has `—`.

**Phase rows.** Every phase that has started has one, always, in the order they started. A phase is the Flow's (§2.3),
and so is its wall time. Its tokens and cost are the sums over its calls, what its running calls have used so far
included (`193 kt` for `build`). The row holds its start, glyph, name, time, tokens and cost. Its result says what it
was made of and what failed, `22 prompts · 9 tools · 1 failed`; the running phase's starts with its usual time, `of
~46s · 15 prompts · 1 tool`.

**Step rows** sit under their phase, in the order they started: the calls (prompts, tools, agents), the decisions `◆`
and the reports `▸`. A loop, a branch and any other container have no row; they are in the names. Rows are handed out
for the whole run at once, whatever phase a step is in: failures and warnings first, then the longest calls, then the
decisions that took `else`, then the other decisions and the reports, until the list is full. There is no cut-off in
seconds: a short run has rows left for its short steps. While the run goes on, a longer call takes the row of a
shorter one.

**The fold** is on the phase's own row: `+ 17 more · longest 5.2s` counts the steps not shown and names the longest of
them, `+ 3 steps · longest 0.4s` when none of the phase's steps is shown. `enter` on a phase opens all of its steps, and
`enter` again folds them; the list then scrolls.

**Names.** A step is named by its lanes, then by itself, without the phase: the pass's label, else its item, as in the
Flow (`repo-a › src/orders/guard.cs`). A pass with more than one step adds the step (`repo-a › test`). `iter_N` is never
printed: a pass with neither label nor item is `pass N`. A name that doesn't fit loses its folders first
(`repo-b › ⋯/window_picker.test.ts`), never its lane or its file name.

**Result**, by kind:

| Kind | Result |
| --- | --- |
| prompt | the reply's first words |
| tool | the last line it printed, else `exit 0` |
| agent | `7 turns · 6 tools · 1 file +2 −0`, the files and lines only when it changed any |
| handled failure | `exit 1 · handled ·` and the error, `handled` in the warning colour |
| failure that ended the run | `exit 1 ·` and the error, in the error colour |

**Now.** The rule reads `━━ Now 17:48:02 · 36.1s · build · 8 running`. Below it there is a row per running call, first
started first, and none for the containers around it: start, glyph, name, time and what the call is doing, in the
Flow's words (§2.3). Without a result column that text takes the place of tokens and cost. When the running calls need
more than about half of the list, the first ones and the selected one keep their rows and one row counts the others,
`+ 3 more running · 2 Flow` (`tape--build--80x24`).

**Ahead** is one line, `ahead  check ~24s · fix ~17s in 4 of 10 · verify ~30s · 3 more`: the waiting phases with their
usual times, and `in N of M` for one that did work in fewer than all of the last *M* runs. Steps inside a waiting phase
are not listed, nor are branches that can no longer run.

**One agent running alone** (`tape--verify--187x61`). Its row is in the record, under its phase, with its turn and
context. Its finished tool calls follow under it, latest at the bottom: start, glyph, tool and target, time, and as the
result what the agent said before the call. The open call is the Now row. Reads and searches that follow each other fold
into one row, `+ 6 reads and searches`; the last eight rows show, and one above them counts the earlier calls. The
fixture's agent makes too few calls for either row to appear in a frame.

**Ended** (`tape--ended--187x61`). The rule becomes `━━ Run Ended · OK · 2m21s · 17:49:46`, and the rows of Now and
`ahead` go to the record. A failed run reads `━━ Run Failed`, in the error colour; the step that ended it has the first
row to be handed out, and the phases that were never reached have none.

**Before the first event** the rule reads `━━ Starting · cof 0.1.0 launching · no events yet ━━`, over the `ahead` line.

**Detail pane** (right, 69 columns at 187 and 44 at 120): the selected row's step.
- The step's own `description:` comes first, wrapped in full. Then Status, Type, Tokens, Usual, Share, a tool's
  Command and Exit, then the prompt sent and the reply in full, each under a titled rule with its token count (`──
  Reply · 41 t ──`). Keys are right-aligned and a value wraps under its own column.
- A running prompt has First token, Received and Sent in place of Tokens and Share, and `── Reply So Far ──`, which
  follows the end of the reply as it grows.
- An agent has Cached after its Tokens, the part of its input read again from cache, and Asked, its prompt's first
  lines. Then its Turn, Tool, Tools, Context and Cost, `≥$0.12` while it runs, and its Transcript. The pane opens on
  the **latest** calls, the newest at the bottom; when they don't all fit, a row above them counts the earlier ones (`…
  77 earlier calls`).
- A tool's output keeps its last 20 lines, under a `… n earlier lines` row; opened full screen it is whole.
- A selected phase shows its Status, its time, its usual time with its range and `runs N of M`, its tokens and cost,
  and its own `description:`. With the run ended and nothing selected the pane is the run's: Outcome, Tokens, Usual,
  Effects, Decision, Largest, each handled failure's error, and the run's summary value.
- `■ Run Started`, reached with `↑` from the top row or `Home`, has Name, File, Description, Started and Engine.
- `tab` gives the pane the focus: `↑↓`, `PgUp`/`PgDn` and `Home`/`End` then scroll it, and `esc` or `tab` gives the
  focus back. Its borders read `↑ n above` and `↓ n more` when it overflows, and another selection starts it afresh.

**Previews (`p`)** are off to begin with, at every size: they double the height of a row, and the pane has the prompt.
On, each prompt has one faint line under its row, the start of the text sent (`› Is this issue a bug…`) or, while it
runs, the end of its reply so far (`⋯ `). The rows they take come out of the record's.

**Usual (`t`)** swaps the token column for each step's and phase's difference from its usual, `+47%`, coloured as §3.6
says, and the title adds `vs Usual · 10 Runs`. `t` again brings the tokens back (the key bar then reads `t Tokens`).

**What folds first** when room runs out:
1. Reports and decisions, then the shortest calls, into the count on their phase's row.
2. Running calls past half of the list, into `+ N more running · 2 Flow`.
3. The end of the `ahead` line, into `N more`.
4. Columns: `result` at 120, the detail pane at 80.
5. The Totals row, by §3.3.

Phase rows don't fold. When even they don't fit, the list scrolls and stays at its end while osi follows.

**Where the values come from.** Phases, usual times, `in N of M` and the ETA are the Flow's (§2.3). A step's start,
time, tokens and reply are in osi's model today. New to the Tape:

| Value | Source |
| --- | --- |
| cost of a step | `meta.cost_usd`; `meta.live.cost_usd` for a running agent |
| item names | `meta.pass_labels`, else the loop's item, by the Flow's rule |
| result | `meta.stdout`, the step's `value`, and an agent's `meta.raw` (`turns`, `tool_calls`, `files_changed`, `lines_added`, `lines_removed`) |
| a failure's exit code | `meta.exit_code`; **missing** on a failed step in the fixture, where the code is only in the text of `meta.error` |
| an agent's tool calls | the transcript, which osi already reads into calls with target, outcome and time |
| what the agent said before a call | the same transcript; osi keeps only the last reply, so each reply **has to be kept** with the call after it |

**Keys.** `↑↓` select a row, phases included. `enter` opens or folds a phase, and opens a step full screen. `tab`, `p`
and `t` are above; `f` goes back to following, and is on the key bar only while the run goes on.

**Sizes.** 187×61 has every column and the pane; its Totals row is as wide as the list, 118 columns, and gives up the
counts in brackets. 120×30 loses `result`, and the Totals row the cached share, the ETA's `if` part and `Effects`
too. At 80×24 (below) the pane goes as well, `enter` opens a step's details in its place, and `p` is in Help only.

```text
 osi  change · verdant-warbler · ● Running 36.1s               TAPE    17:48:02
╭─ Tape · Phase 4 of 10 · 8 Running ───────────────────────────────────────────╮
│ started    step                                      time    tokens     cost │
│ 17:47:25 ✓ intake  + 3 steps · longest 0.4s          0.4s      98 t        — │
│ 17:47:26 ✓ plan  + 1 more                           20.4s    218 kt    $0.20 │
│ 17:47:26   ✓ write_plan                             20.3s    218 kt    $0.20 │
│ 17:47:46 ✓ setup  + 3 steps · longest 0.6s           1.5s                    │
│ 17:47:48 ● build  + 7 more · longest 7.7s           13.9s    193 kt   ≥$0.20 │
│ 17:47:51   ✓ repo-b › ui/cart/summary.ts             8.5s   25.8 kt    $0.03 │
│ 17:47:51   ✓ repo-b › ui/cart/window_picker.ts       9.7s   31.2 kt    $0.03 │
│ 17:47:52   ✓ repo-a › src/orders/mapper.cs           9.3s   28.8 kt    $0.03 │
│━━ Now 17:48:02 · 36.1s · build · 8 running ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━│
│ 17:47:51 ● repo-b › ui/cart/controller.ts           10.1s   writing · 246 t  │
│ 17:47:51 ● repo-b › ui/orders/list.ts               10.1s   writing · 228 t  │
│ 17:47:52 ● repo-a › src/orders/guard.cs              9.7s   writing · 210 t  │
│ 17:47:59 ● repo-a › src/api/orders_controller.cs     2.2s   thinking 2.0s    │
│ 17:48:01 ● repo-b › ui/orders/status.ts              0.4s   thinking 0.2s    │
│          + 3 more running · 2 Flow                                           │
│ ahead    check ~24s · fix ~17s in 4 of 10 · verify ~30s · ship <1s · 2 more  │
│──────────────────────────────────────────────────────────────────────────────│
│ Totals ≈↑408k ↓3.4k · 411 kt  -2% Usual  ETA 17:49:29  Cost ≥$0.40           │
╰──────────────────────────────────────────────────────────────────────────────╯
 ✓ build › ⋯ › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago
 ↑↓ Select  enter Open  t Usual  f Follow  0-3 Screens           ? Help  q Quit
```
*`frames/tape--build--80x24.mock` · [png](frames/tape--build--80x24.png)*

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
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -2% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs  Cost ≥$0.40  │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 ✓ build › repo-a › edit_files › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago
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
- **Scale:** linear, from 0 to the smallest of 1, 2, 4 and 8 times a power of ten that holds the largest column. While
  the run goes on the top only grows, also when wider columns lower the peak; once it has ended the top is fitted to the
  whole run. It is labelled at each quarter with 16 rows, and at the top and the middle with fewer.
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
- **Cost** follows §3.3's rule on every row. A phase that has a price for only a part of its tokens says so at the end of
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
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -2% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs  Cost ≥$0.40  │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ Pass 1 · repo-a · Selected ───────────────────────────────╮╭─ Story · Decisions and Failures ───────────────────────╮
│ Status      ● Running  edit_files · 9.7s · slot 1          ││ 17:47:46 ◆ reuse_checkout → else                       │
│ Plan_files  ✓ Done  ↑29.9k (23.6 kt cached) ↓162 · 30.1 kt ││ 17:47:48 ⟳ repos · 2 passes · 2 wide                   │
│ Edit_files  ⟳ pass 4 of 10                                 ││ 17:47:51 ◆ clean_first → else                          │
│                                                            ││ 17:47:51 ⟳ iter_1 › edit_files · 12 passes · 4 wide    │
│                                                            ││ 17:47:51 ◆ clean_first → then                          │
│                                                            ││ 17:47:52 ⟳ iter_0 › edit_files · 10 passes · 4 wide    │
╰────────────────────────────────────────────────────────────╯╰────────────────────────────────────────────────────────╯
 ✓ build › repo-a › edit_files › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago
 ←→ Scroll  ↑↓ Lane  enter In  esc Out  [/] Pass  f Follow  t Timeline  0-3 Screens                      ? Help  q Quit
```
*`frames/flow--build--120x30.mock` · [png](frames/flow--build--120x30.png)*

The run's phases sit on one track, and the running phase opens below it. `flow--build`, `flow--check`, `flow--verify`
and `flow--timeline` are this section's frames.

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
| never ran, and the run has ended | `not run`, the whole station faint | empty |

`■ End` is faint until the run has ended, however it ended, whether or not every phase ran.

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
- **Too little room** for the running calls, with room for the lanes: the lane showing the most calls gives up one at a
  time, ties in lane order, and its last row counts those first (`+ 1 more running · 3 more done · 3 waiting`,
  `flow--build--120x30`).
- **Too little room for the lanes:** finished lanes fold first, in the order they are drawn, then waiting ones, from the
  last back, until every running lane and call has its row: every lane that isn't running folds before any call gives
  up its row. The last row of their group, below the lanes still drawn there, counts them, `+ 40 more lanes done · 12
  lanes waiting`; two are the fewest that fold. When the running lanes alone don't fit, the last row of all counts
  what is left, lanes and calls apart (`+ 1 more lane running · 2 more calls running`).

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
  beside the span, on the right, or on the left when the right has no room, or on the line under the phase's when
  neither side has. A waiting phase has no span.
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

**Selection and the panes below.** While following, the first running pass or call below the rule is selected, however
deep it lies (in `flow--check--187x61` `repo-a`, not the branch `inspect` it is in), else the first running row. A
selected call has its step's pane, starting with the step's own `description:`; a selected lane has
the pass pane (`Pass 1 · Selected`: Status, one line per step, Produced); `■ Start` has the run's own pane, the same
fields as the Tape's `Run Started`; `■ End` is never selected. The pane's title is what names the selection: the rows
above carry no mark. The **Story** pane is the run's decisions and failures as a short log (`■ run started · change`,
`◆ reuse_checkout → else`, `⟳ repos · 2 passes · 2 wide`); a sequential loop's line says nothing about its width.
The pass pane's title reads the pass's own label, or else its `each` item, and `Pass 1 · Selected` with neither; its
key column widens to two cells past the longest step name, a name over 16 cells cut with `⋯`.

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
│   ▹ input + 3 finished phases          17:47:48  1.1 kB │ By       prompt · staged/writer · 28.8 kt                  │
│   ● build                                        4.7 kB │ Written  17:48:01 · 0.4s ago · took 9.3s                   │
│     ● repo-a                                     2.5 kB │ Holds    text · 479 B                                      │
│         plan_files                     17:47:51   949 B │ Refer    │
│       ◆ clean_first                    9.7s ago   104 B │          .edit.value}}}}                                     │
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
│ Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -2% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs  Cost ≥$0.40  │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 ✓ build › repo-a › edit_files › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago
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
- **Glyphs** mark exceptions only: `●` running, `✗` failed, `◆` a decision, `▹` folded and `▾` opened. A stored value is a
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
| calls out | the steps whose provider is HTTP, a database or MCP: `meta.provider`; request `meta.params_rendered`, reply `value`, time as above, failure `meta.error` |
| an HTTP call's method, address and status | `meta.params_rendered.method` and `.url` (host and path, §3.4); `meta.status_code` |
| an MCP call's server and tool | `meta.raw.server`, `meta.raw.tool`; it has no status, so `✓` or `✗` |
| a database call's address | SurrealDB: `meta.raw.url`, `.namespace` and `.database`. Postgres: **new**, the state has only `meta.raw.mode` and `.rowcount` |

**What folds first.** The `VALUE` column, then the finished phases into one row (`▹ input + 3 finished phases`) and Files and
Calls Out into another (`Files 1 · plan.md   Calls Out none`), which leaves the quiet line out. Then the lanes the cursor
isn't in, and what the cursor's own lane stored before its running step. §5 has the two smaller sizes.

**Keys.** While osi follows, the cursor stands on the newest value and the right side shows it. `↑↓` select an entry and turn
following off; `f` follows again, and an ended run doesn't offer it. `enter` opens or folds a group, and opens a value's
step. `tab` goes into the value, where `↑↓`, `PgUp` and `PgDn` scroll it, and `tab` or `esc` goes back. `y` copies the
reference. `/` searches: the list keeps the entries whose key or value matches, with the groups they are in, and `esc` ends
it. `/` is in Help only, and so is `y` at 80 columns.

### 2.5 Runs

```text
 osi  Runs · ● 3 Running · ✓ 1 Ended · ✗ 1 Failed                                                       RUNS    17:49:30
╭─ Runs ───────────────────────────────────────────────────────────────────────────────────────────────────────────────╮
│     RUN                DOCUMENT      TIME   TOKENS  USUAL    COST  EFFECTS    ENDS                                   │
│ ❯ ● Delivery windows   change.yml   2m04s   1.7 Mt    +0%  ≥$1.79    90/98    ETA   17:49:46 · ~16s left             │
│     ✓✓✓✓✓✓●··· 7/10 verify 15.4s of ~30s   next ship <1s · release <1s · report <1s                                  │
│     ╚═ ● walk_through               15.4s  agent · turn 4 · bash task order --change 14:00-16:00 · ctx 30k           │
│                                                                                                                      │
│   ● Cart totals        change.yml   1m13s   911 kt    +3%  ≥$0.94    49/78    ETA   17:50:22 · ~52s left             │
│     ✓✓✓✓●····· 5/10 check 3.7s of ~24s   next fix ~17s in 4 of 10 · verify ~30s · ship <1s · release <1s · 1 more    │
│     ╠═ ● inspect › repo-a            3.7s  ● files 0 of 10 · 3 running · longest src/orders/repository.cs 3.7s       │
│     ╠═ ● inspect › repo-b            3.7s  ● files 0 of 12 · 3 running · longest ui/cart/controller.ts 3.7s          │
│     ╠═ ● checks › repo-a             3.7s  ● each_check 1 of 4 · 2 running · longest lint 3.7s · rules loaded        │
│     ╠═ ● checks › repo-b             3.7s  ● each_check 1 of 4 · 2 running · longest lint 3.7s · rules loaded        │
│     ╚═ ● typed                       3.7s  tool · checking repo-b                                                    │
│                                                                                                                      │
│   ● Order status       change.yml   36.1s   411 kt    -2%  ≥$0.40    20/50    ETA   17:50:57 · ~1m left              │
│     ✓✓✓●······ 4/10 build 13.9s of ~46s   next check ~24s · fix ~17s in 4 of 10 · verify ~30s · ship <1s · 2 more    │
│     ╠═ ● repo-a                     13.9s  ● edit_files 3 of 10 · 4 running · longest src/orders/guard.cs 9.7s       │
│     ╚═ ● repo-b                     13.9s  ● edit_files 2 of 12 · 4 running · longest ui/cart/controller.ts 10.1s    │
│                                                                                                                      │
│   ✓ Holiday hours      change.yml   2m21s   1.9 Mt    +6%   $1.91  102/102    ended 17:48:52 · 38s ago · ok          │
│     ✓✓✓✓✓✓✓✓✓✓ 10/10   ✗ check › coverage repo-b failed, handled                                                     │
│                                                                                                                      │
│   ✗ Refund rules       change.yml   1m21s   1.2 Mt    +3%   $1.26    83/93    ended 17:48:16 · 1m14s ago · failed    │
│     ✓✓✓✓✗····· 5/10 check 12.3s  ✗ coverage: repo-b is under its floor                                               │
│ ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────── │
│ Totals ≈↑6.2M ↓41.8k · 6.2 Mt  across 5 runs  first ends 17:49:46  last ends 17:50:57  Cost ≥$6.30                   │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 ✓ Order status · build › repo-a › edit_files › src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago
 ↑↓ Select  enter Open  t Timeline  x Dismiss                                                             ? Help  q Quit
```
*`frames/runs--five--120x30.mock` · [png](frames/runs--five--120x30.png)*

`osi` with no document opens Runs: every run osi knows of, on one screen. It answers which run is which, where each
one is, what it is doing and when it ends, and it keeps a finished run's outcome until someone has seen it. The frames
are `runs--five`, `runs--one-running` and `runs--clock`. Their runs are moments of the `lanes/` fixture moved onto one
clock: the durations, counts and tokens are the fixture's, the five labels are made up, and `Refund rules` is the same
run stopped at its handled failure as if that had ended it.

Runs opens even when only one run is going, with that run selected, so its Flow is one `enter` away and the finished
runs are seen. With nothing running it opens on the finished and earlier runs; with none of those either, it says where
it looked (§7.2) and lists the three ways to start a run, as Select does today.

**Header.** `osi  Runs · ● 3 Running · ✓ 1 Ended · ✗ 1 Failed`: the runs going, and the finished ones not yet dismissed.
A run counts as running only until its `run_end`. The chip is `RUNS`.

**Order.** Three groups: the running runs, first started first; `finished  these stay until dismissed`, latest end
first; `earlier  from the history, open read-only`, latest end first. A run that ends moves once, to the top of the
finished ones. A failed run has no special place: the header counts it in red.

**A run's head row**, in columns named once at the top:

| Column | Holds |
| --- | --- |
| `RUN` | the glyph and the run's label (`--label`), else the document's `name:`, else its file name, the last two with the generated name (`change · misty-spruce`, §3.1) |
| `DOCUMENT` | the document's file name |
| `TIME`, `TOKENS` | so far, or for the whole run |
| `USUAL` | the difference from usual, as on the Totals row, coloured by §3.6; `—` when osi has no figure |
| `COST` | by the Totals row's rule (§3.3): `≥$0.94` while the run goes on, `$1.91` after |
| `EFFECTS` | done of all, `49/78`; an earlier run has its count alone, `102`, since the history record keeps no total |
| `ENDS` | running: `ETA 17:50:22 · ~52s left, +17s if fix runs (4 of 10)`; finished: `ended 17:48:52 · 38s ago · ok`, or `· failed in check › coverage repo-b` |

**Under a running run:** its phase track with the two lines under each phase, failed steps hung from their phase, all
as in the Flow (§2.3), then a row per innermost lane of the running phase: name, time, passes done of all, how many
calls are running, and the one running longest with what it is doing. A single call has the Flow's text; a running
agent its turn, tool and context.

**Under a finished run**, one row: a glyph per phase and the count (`✓✓✓✓✗····· 5/10 check 12.3s`), the failure, in the
error colour when it ended the run and the warning colour when it was handled, and the run's last `report` (`said …`).

**One run going** (`runs--one-running--187x61`). Its block opens to the Flow's lanes and calls. Its waiting calls fold
into `+ 4 waiting` so that the runs below keep their rows.

**Finished runs stay** until dismissed, also when osi is closed and opened again. `x` dismisses the selected one, `X`
all of them; a dismissed run is one of the earlier ones from then on. `x` does nothing on a running or an earlier run.
`X` is in Help only.

**Totals:** all runs of the first two groups, `Totals ≈↑6.2M ↓41.8k · 6.2 Mt  across 5 runs  first ends 17:49:46  last
ends 17:50:57  Cost ≥$6.30`; with one run going `ends 17:50:22`, with none no end. The status line has the newest
finished step across the runs, with the run's name in front (§3.2).

#### The runs on one clock (`t`)

![Runs on one clock](frames/runs--clock--187x61.png)

*`frames/runs--clock--187x61.mock`*

`t` shows the same runs as lanes against time, and `t` again the blocks. It takes the place of the Combined Signal: it
shows overlap, gaps and the order in which the runs will end.

- **One axis** for all runs, from the first start to the last ETA; the first row states the scale (`2s per column`). `┃`
  is now, through every lane. Ticks follow the Flow timeline's rule (§2.3). Earlier runs are not on it.
- **A lane** is a run's phases: `├ build ──┤` has run, `├╌ check ╌┤` is ahead at its usual time. A phase that did work
  in fewer than half of the last runs is named, not drawn, as in the ETA (`+17s if fix runs (4 of 10)`). The ETA
  stands at the lane's end; a finished run has `ok` or `✗ failed` there. A phase's name never sits under the Now line:
  when it fits on neither side, only the left column names it (`verify 15.4s of ~30s`). Failures are marked `✗` where
  they happened.
- **Under each lane** its input per minute, two rows high, every run on the same scale: `█` new input, `░` input read
  again from cache.
- **Below the lanes** the same for all runs together, with its peak (`peak 4.1 Mt/min at 17:48:48`). The lanes say which
  run is spending, the total how much at once.

An agent's input is drawn over its turns, a prompt's over its own time; input whose call hasn't reported yet is not
drawn.

**What folds first:**
1. The earlier runs, from the oldest up; 120×30 and 80×24 show none in the frames.
2. Every run's track, into a glyph per phase, the running one's place and what is next:
   `✓✓✓✓●····· 5/10 check 3.7s of ~24s   next fix ~17s in 4 of 10 · 4 more` (120 and 80 columns).
3. A running run's lanes, into one row, `11 running · longest src/orders/repository.cs 3.7s` (80 columns, and any size
   when the runs don't fit).
4. Finished runs, to their head row.
5. Whole runs, from the end of the list, into `+ N more`. The selected run is always in view.

At 80 columns the document, `USUAL`, `EFFECTS` and the column heads go too. No frame shows more runs than fit.

**Where the values come from.** Label, document, start, outcome, tokens and effects are read today for each run; an
earlier run's are in its history record (`HistoryRecord.label` and the fields beside it). New:

| Value | Source |
| --- | --- |
| track, lanes, usual times and ETA | the Flow's model, **for every run at once** rather than for the one that is open |
| cost | `meta.cost_usd`, `meta.live.cost_usd` |
| finished runs that stay | **missing:** a run's registry entry goes when it ends (§7.2) |
| input per minute | as on the Signal: the time and the cached part of each of an agent's turns are **missing** from the state. The frame takes the times from the transcripts and counts a turn's growth as new |

**Keys.** `↑↓` select, `enter` opens the run on its Flow, `esc` from there comes back, `t`, `x` and `X` are above. On
the clock `←→` scroll and `+/-` zoom.

```text
 osi  Runs · ● 3 Running · ✓ 1 Ended · ✗ 1 Failed               RUNS    17:49:30
╭─ Runs ───────────────────────────────────────────────────────────────────────╮
│ ❯ ● Delivery windows  2m04s   1.7 Mt   ≥$1.79   ETA   17:49:46 · ~16s left   │
│     ✓✓✓✓✓✓●··· 7/10 verify 15.4s of ~30s   next ship <1s · 2 more            │
│     walk_through 15.4s  agent · turn 4 · bash task order --change 14:00-16:⋯ │
│                                                                              │
│   ● Cart totals       1m13s   911 kt   ≥$0.94   ETA   17:50:22 · ~52s left   │
│     ✓✓✓✓●····· 5/10 check 3.7s of ~24s   next fix ~17s in 4 of 10 · 4 more   │
│     11 running · longest src/orders/repository.cs 3.7s · writing · 117 t     │
│                                                                              │
│   ● Order status      36.1s   411 kt   ≥$0.40   ETA   17:50:57 · ~1m left    │
│     ✓✓✓●······ 4/10 build 13.9s of ~46s   next check ~24s · 5 more           │
│     8 running · longest ui/cart/controller.ts 10.1s · writing · 246 t        │
│                                                                              │
│   ✓ Holiday hours     2m21s   1.9 Mt    $1.91   ok · 38s ago                 │
│     ✓✓✓✓✓✓✓✓✓✓ 10/10   ✗ check › coverage repo-b failed, handled             │
│                                                                              │
│   ✗ Refund rules      1m21s   1.2 Mt    $1.26   failed · 1m14s ago           │
│     ✓✓✓✓✗····· 5/10 check 12.3s  ✗ coverage: repo-b is under its floor       │
│ ──────────────────────────────────────────────────────────────────────────── │
│ Totals 6.2 Mt  first ends 17:49:46  last ends 17:50:57  Cost ≥$6.30          │
╰──────────────────────────────────────────────────────────────────────────────╯
 ✓ Order status · build › ⋯ › src/orders/mapper.cs › edit finished · 0.4s ago
 ↑↓ Select  enter Open  t Timeline  x Dismiss                     ? Help  q Quit
```
*`frames/runs--five--80x24.mock` · [png](frames/runs--five--80x24.png)*

### 2.6 Select, All and the Combined Signal

Runs replaces all three. Select's list and its Recent Runs are Runs' groups; the All tiles go, because a block carries
what a tile showed and the Flow has the rest; the Combined Signal gives way to the clock. osi still draws them until
Runs does, and `select--*` and `all--*` show them as they ship.
- **Select:** bare `osi` attaches straight away to a single run, lists several with an `All` row on top, and with none
  shows Recent Runs and the ways to start one (`select--normal`, `select--empty`).
- **All:** a full osi per running run, tiled at 56×20 or more; `0`–`3` switch every tile, `enter` opens the focused one
  (`all--tape`, `all--signal`).
- **Combined Signal (`u`):** every run's tokens on one trace, stacked in the run's colour, with a Per Run table
  (`all--combined-signal`).

---

## 3. The language every screen shares

### 3.1 Header band

`osi  <where> · <name> · <status>` on the left; the screen chip and the clock on the right. *Where* is the run's own
name when it has one (`streaming`: the document's own `name:`, rendered at run start, or `--label`), else the
document's file name (`demo.yml`); `Runs` off a single run. *Status* is `● Running 3.6s`, `✓ Ended 5.1s`, `✗ Failed
0.0s`, `◌ Starting 0.0s`, on Runs `● 3 Running · ✓ 1 Ended · ✗ 1 Failed` or `◌ Nothing Running`. The chip is the
screen's name in capitals on the secondary accent: `TAPE`, `SIGNAL`, `FLOW`, `STORE`, `RUNS`. The band sits on the
inset background.

**The name.** Every run gets a short, memorable name (`amber-falcon`), two words from fixed adjective and noun lists,
hashed from its own run id (FNV-1a 64) so the same run reads the same name on every screen, including its own row
among the earlier runs once it has ended. It shows right after the run's own name or the document: in the header band
above, in the plain listing of bare `osi` without a terminal, and on Runs for a run without a label. A run with no
name yet (`run_start` hasn't arrived) shows none; two runs that land on the same name on one screen both add the first
four hex digits of their own id (`amber-falcon·0299`). Where the name tells two runs of the same document apart, it
replaces the parent-directory tie-break of §7.2; the parent directory stays only for a run with no name yet.

On Runs the label's column is as wide as the longest on screen; the document gives way before a label is cut (at its
end, with `⋯`). A run's own header band, short of room, gives up the generated name first (cut with `⋯`, or dropped
outright with its `· ` under four cells), then cuts the run's own name at its end with `⋯`; a file name is never cut
there, and the clock on the right is never clipped. `--glance`'s one line shows the run's own name in the document's
place too, never the generated name, and cuts a long name at its end with `…` where it would keep a file name's tail.

### 3.2 Status line and key bar

The status line is one line under the body: the newest finished step with its tokens and age on every screen that
watches a run (on Runs, across the runs, after the run's name); with nothing running, what the screen is doing. It
names the step by its phase, its items and itself, never by `iter_N`: `build › repo-a › edit_files ›
src/orders/mapper.cs › edit finished · ↑28.5k ↓238 · 0.4s ago`. A pass is its label, else its item, else `pass N`;
below the phase, loops and parallel sections aren't named, but for a loop inside another loop's pass (`edit_files`).
When the line is too narrow, it is cut in this order, only as far as needed:

1. the parts between the phase and the last item become one `⋯`: `build › ⋯ › src/orders/mapper.cs › edit finished`;
2. the tokens go (`runs--five--80x24`);
3. what stands between the last item and the step's own name becomes `⋯`: `build › repo-a › ⋯ › clean finished`;
4. the phase goes, a leading `⋯ ›` in its place: `⋯ › src/orders/mapper.cs › edit finished`;
5. the age goes, and then, on Runs, the end of the run's name (all of it, with its ` · `, under four cells);
6. the item loses its folders, as on the Tape (§2.1): `⋯ › ⋯/mapper.cs › edit finished`;
7. the line ends with `⋯`.

The line never carries key instructions. The key bar is the last line: keys in the accent colour, labels in Title
Case, `? Help  q Quit` at the right.

### 3.3 Totals row

Pinned above the bottom border of the main pane on every screen, never dependent on the selection. In full:

```text
Totals ≈↑408k (318 kt cached) ↓3.4k · 411 kt  -2% Usual  20/50 Effects  ETA 17:49:29, +17s if fix runs (4 of 10)  Cost ≥$0.40
```

The total is the pane's one bold figure; the deviation is coloured by §3.6. The ETA is one figure on every screen
(§3.5): a clock time, followed by each rarer phase still ahead, `+17s if fix runs (4 of 10)`. Several are separated by
commas, in plan order: `ETA 17:49:29, +17s if fix runs (4 of 10), +3s if notify runs (2 of 10)`. An ended run shows its
end time. On Runs the row is for all runs of its first two groups (§2.5).

**When the row is too narrow,** the counts in brackets go first, then the cached share, then the `if` parts one at a
time, the last one first, then `Effects`. At 187 columns every screen keeps the `if` part; the Tape's row, 118 columns
wide beside its detail pane, does so without the counts.

**Cost** is the sum over the run's calls (`meta.cost_usd`, `meta.live.cost_usd` for a running agent), on every screen
by the same rule. While the run goes on it reads `Cost ≥$0.40`: a running call's price can still grow, and a prompt
reports none before it ends. Once every call has reported it reads `Cost $1.91`. Calls that report no price are named
by their share of the run's tokens, from 1%: `Cost ≥$1.79 · 4% unpriced`; a finished run keeps its `≥` only then. Below
1% nothing is said (in the `lanes/` fixture 231 t of 1.9 Mt have no price). With no price at all it reads `Cost —`.

The cost of a phase or a call follows the same rule for its own calls, so a running one's has the `≥` too: `≥$0.12`.
One that has tokens and no price reads `no price` where its column has room for the words (the Signal's ledger) and `—`
where it doesn't (the Tape's cost column).

### 3.4 Rows and the Now band

A row is glyph, name and what the step did or is doing; the Tape's columns are in §2.1, the Flow's rows in §2.3. A
step is named by its lanes: a loop's own `pass` line (or a late attach's own `meta.pass_labels`) names a pass, else
its item does, and `iter_N` is not shown. A step's own `start` line or `meta.label` names it the same way, appended as
` · <label>` when the label differs from the step's own name. A label read off an event line is kept once its own node
has left the state. Parents and `›` are dim, the step's own name in the row's colour. The Now rule is `━━ Now 17:48:02
· 36.1s · build · 8 running ━━` on the Tape; it changes with the run: `Run Ended · OK · 5.1s · 12:50:52`, `Run Failed
· 0.0s · 12:48:49`, `Starting · cof 0.1.0 launching · no events yet`.

A running prompt reads the model's own phase and elapsed, from the engine's own
`meta.live.phase`/`phase_started_at`/`thinking_ms` (never osi's own clock): `waiting 8.0s` before the first token;
`thinking 25.0s` while still thinking (`thinking_ms` plus the time since `phase_started_at`); `writing 12.0s · thought
25.0s` once writing (`phase_started_at` to now, then the thinking stretch that came before it, dropped when there was
none); the phase word alone, no times, when an older engine sends `phase` without the two timing keys. "Now" is the
run's own observed clock, never the wall clock still ticking on a replayed or ended run. Its own preview line, once
previews are on, follows the tail of `meta.live.text_tail` instead of the text sent, cut from the left to the row's
own width and prefixed `⋯ ` to mark that more is still coming; whitespace runs and newlines in the tail collapse to
one space each. A `report` is a `▸` row of the Tape's record. An `http` tool's own row and pane read the method, the
host and path (never the query string or userinfo), the status and the reply's own summary. A row whose own node has
left the state (a step of a completed `use` child with `outputs:`) keeps the text it last showed -- the reply's own
first words, its own preview line, and for its own pane, the opening and closing lines of the prompt sent and the
reply, a few hundred characters each -- never the whole text; the pane says the full text left the state with the
`use` child.

### 3.5 Tokens

- **Counts with their unit** use one formatter: below 1,000 the count is exact (`215 t`); from 1,000 it shows one
  decimal below 100 of its unit and none from 100, scaling through `kt`, `Mt`, `Gt` and `Tt` (`1.9 kt`, `18.0 kt`,
  `142 kt`, `35.4 Mt`, `1.2 Gt`, `1.0 Tt`), carrying into the next unit on rounding (`999,960` -> `1.0 Mt`).
- **Unit bar.** The Tape has none any more (§2.1); its shipped form is `▰ = 50 t`, eight cells, so a bar is full at
  400 tokens; the count is always printed, `215 t`, `1.9 kt`. The legend states the unit in every panel title that has
  bars. The unit is a constant per run, shown in the title; deriving it from history (the smallest of 10, 20, 50, 100,
  200, 500 that keeps the usual largest step inside eight cells) is an open decision (§9).
- **Arrows carry no unit**, scaling with the same rounding and a one-letter suffix instead: `↑212 ↓3`,
  `↑1.2k ↓56`, `↑35.4M ↓203k`, `↑1.2G ↓98.8k` is sent and received; the total carries the full unit (`t`/`kt`/...).
- **Loop rows** of the shipped Tape show a sparkline of finished passes and the per-pass average, `130 t/p`, scaling
  the same way (`5.2 kt/p`).
- **Usual** is the median over a pool of the document's runs in history, per step and for the whole run:
  `~24s` on what is ahead, `+47%` next to a finished step, `+12% Usual` in the totals. The pool is the newest 20
  successful runs of the same document path (`history.rs`), across the document's versions; the whole run's own figures
  use the pool's runs of the same version. Three runs are enough to show it; with fewer, `usually` and the deviation are
  absent and the ETA reads `—`.
- **ETA** is a clock time, on every screen the same: now, plus what is left of the running phase's usual time (nothing
  once it is over it), plus the usual time of every waiting phase that did work in at least half of the pool's runs. A
  phase is a step of the run's own level; its usual time and "did work" are §2.3's. When several phases run at once, the
  largest remainder counts. A phase with no usual time adds nothing, and when no phase has one the ETA reads `—`. A
  waiting phase that did work in fewer than half of the runs, but in at least one, is named after the time on the Totals
  row, `+17s if fix runs (4 of 10)`; anywhere else the ETA is the time alone.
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
| `▹ ▾` | a folded and an opened group in the Store | `fg.faint` |
| `▸` | a `report` | `status.info` |
| `━` | the Now band and head rules | by run state |
| `┃` | the Now sweep on a trace | `accent.primary` |
| `›` | path separator in step names; a preview line | as the text |

### 3.8 Numbers, times and truncation

Tokens scaled through `t`/`kt`/`Mt`/`Gt`/`Tt` (§3.5); durations `3.0s`, `5.1s`; ages `0.6s ago`; clocks
`12:50:50` in local time, the same instant on the whole frame; percentages `+47%`, `-16%`, `45%`. Text that does
not fit is cut with `⋯`, never wrapped in a row; panel titles are shortened before they overflow (the Signal's drops
`0.3s per Column` at 80 columns). Counts in chrome are `Phase 4 of 10 · 8 Running`, `3 Running · 1 Ended · 1 Failed`
and `6/14 Effects`.

---

## 4. Keys and navigation

| Where | Keys |
| --- | --- |
| Everywhere | `0`–`3` Screens (Tape, Signal, Flow, Store) · `T` Colour theme · `?` Help · `q` Quit, confirms while a run is live · `c` Cancel the run, confirms (listed in Help) · `esc` closes the help, or goes back to where the screen was opened from |
| Tape | `↑↓` Select a row, phases included (`↑` from the top row reaches `■ Run Started`) · `enter` Open or fold a phase, Open a step · `tab` Focus the detail pane (`↑↓`/`PgUp`/`PgDn`/`Home`/`End` scroll it, `esc` or `tab` again gives focus back; below 100 columns, where the pane never draws, neither does this key) · `p` Previews, off to begin with (Help only at 80×24) · `t` Usual, then `t` Tokens to go back · `f` Follow, while the run goes on |
| Signal | `↑↓` Select a phase, a lane or a step · `enter` Fold or open a phase with lanes, Open the step of a single call · `tab` Biggest Calls, and back · `←→` Scrub · `+/-` Zoom (50 ms to 1 min per column, or the whole run) · `Home` Cursor to the run's start · `End`/`n` Now, and follow the running phase |
| Flow | `←→` Scroll while osi follows a running run, Select a station (a phase on the timeline) once it has ended or follow is off (on the run's own level, `←` from the first station selects `■ Start`; `■ End` is never selected) · `↑↓` Lane: a row below the track, a lane or a call; on the timeline Call (in the key bar from 100 columns) · `enter` In · `esc` Out · `[/]` Pass · `f` Follow · `t` Timeline, then `t` Stations to go back |
| Store | `↑↓` Select, and stop following · `enter` Open or fold a group, Open a value's step · `tab` Into the value to scroll it, and back · `y` Copy the reference · `f` Follow the newest value, while the run goes on · `/` Search keys and values (in Help) |
| Runs | `↑↓` Select · `enter` Open the run on its Flow · `t` Timeline · `x` Dismiss a finished run · `X` Dismiss them all (Help only) |
| Runs, on the clock | `←→` Scroll · `+/-` Zoom · `↑↓` Select · `enter` Open · `t` Blocks · `x` Dismiss |

**Navigation.** `osi doc.yml` opens the run on its Flow. `osi` alone opens Runs, with one run going, several or none.
Runs → `enter` → that run's Flow → `esc` from the run's own level → Runs. `?` opens the help over the current screen,
showing its keys and a Key of the symbols, lines and colours it draws. `q` asks for confirmation while a run is live
and quits at once otherwise. Below 80 columns only the Tape is offered, so osi opens a run on it and its key bar drops
`0-3`.

**Keys the shipped TUI binds that the frames do not show** (`crates/oscilloscope/src/keys.rs`): `j`/`k`,
`PageUp`/`PageDown`, `Home`/`End`, `g`/`G` keep working as movement aliases on the Tape's own list (`Home`/`g`
land on `■ Run Started`; also
binding its own detail pane, once `tab` has given it focus) and belong in Help; on the Signal, `Home`/`End`
are its own keys instead (the row above), never the Tape's list jump. `/` filter and `e` errors-only act on the
Tape's rows and belong in Help; `/` also searches the Store (§2.4). `t` cycles the theme today; the design uses `t` for
the Tape's token column, the Flow's timeline and the Runs clock, so theme cycling moves to `T`. `s` (state tree) and
`l` (log) swapped panes on the shipped Flow; this design has no such panes, so they go, as does `z` (the Flow folds what
doesn't fit by itself) and `v`. Besides the Tape, `tab` has a second part to go to on the Signal (Biggest Calls) and the
Store (the value); the Flow and Runs have one list with a cursor.

---

## 5. Sizes

| Size | What shows |
| --- | --- |
| 120×30 and up | The primary layout: main pane with its detail pane beside or below it. |
| Flow at 120×30 | Keeps the track with its two lines, a row for every lane and the most rows for running calls. Folds: `■ Start` and `■ End`; the decisions; `▾ Now` onto the breadcrumb's row; calls past the pane into `+ N more` rows; the ETA's counts in brackets. A lane's steps are cut at the edge. |
| Tape | 150 columns and up: every column and the detail pane. 100–149: no `result` column. 80–99: no detail pane either. 60–79: no `started` column. Fewer rows show fewer steps, then fewer running calls; phase rows stay (§2.1). The Totals row gives up the counts in brackets at 187 columns, the cached share, the ETA's `if` part and `Effects` too from 120 down (§3.3). |
| Runs | 187×61: the track with its two lines, a row per lane, the last report of a finished run, and the earlier runs. 120×30: the track as one row, lanes as rows, no earlier runs. 80×24: two or three rows a run; the document, `USUAL`, `EFFECTS` and the column heads go. 60–79 columns: a run's tokens go as well. |
| 100–119 columns | The same layout; long titles and labels shorten. |
| 80–99 columns | One pane: the Tape without its detail pane (`enter` opens a step's details in its place), the Signal, Flow and Store as in their own rows below. |
| Flow at 80×24 | The track folds to one row: a glyph per phase, the running one's place, name, time and usual time (`✓✓✓●······ 4/10 build 13.9s of ~46s`). What is ahead folds to one row, `ahead  check ~24s · fix ~17s in 4 of 10 · verify ~30s · ship <1s · 2 more`. The decisions, `▾ Now` and, on the Totals row, the cached share, the ETA's `if` part and `Effects` are left out, and the key bar's `↑↓` and `0-3`; a lane shows its running step only. The running calls keep the most rows. |
| Signal at 120×30 | The chart has 6 rows in place of 16. Folds: the Biggest Calls pane, behind `tab`; the steps inside lanes; the rule above the ledger, whose key moves into the title (`▰ Used ▱ Still to Come`); the ETA's counts in brackets. |
| Signal at 80×24 | The chart has 4 rows. Phases that never use tokens are one row, `+ 3 phases without tokens`. Left out: the phases under the axis, `Spent`, `Effects`, the cached part and the ETA's `if` part on the Totals row. `USUAL` shows a finished phase's deviation alone, `CALLS` one count. The key bar leaves out `0-3`. |
| Store at 120×30 | List and value stay side by side. Folds: the `VALUE` column; the finished phases into one row; Files and Calls Out into one row. |
| Store at 80×24 | The value moves below the list, under its name and its reference; the other lines about it and the sections' rules go. Folds as at 120×30, but `VALUE` stays; also the lanes the cursor isn't in, and what its own lane stored before the running step. The key bar leaves out `y`. |
| 60–79 columns | Of a run's screens the Tape only; `0-3` are not offered. |
| rows 24–29 | The Flow's Story pane is the first to go. |
| below 60×24 | The too-small screen: the minimum and `osi --log`. |

The shipped thresholds (`tui.rs`: two-column 80×20, three-pane Flow 100×30, Cost chart 100×30) stay as the
code's breakpoints; the design adds the 60-column Tape.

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
| `status.info` | `#94e2d5` | the `▸` of a `report`; a run's colour in the Combined Signal osi ships today | *new* |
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
| Prompt text and reply | Tape result, previews and detail | `meta.prompt_sent`, `value` | **written only when the prompt finishes**; the running row's preview needs `prompt_sent` at dispatch, or in the `start` event |
| Token progress while a prompt streams | Signal (received grows live), Tape running row | the in-flight estimate (`render::token_bar_in_flight_line`) | **no streamed count**: a `progress` event or `meta.live.tokens_received` updated as chunks arrive |
| Handled failure | Tape, Store | `end` with `ok:false` on a step while the run goes on; `meta.error`, `exit_code` | none |
| Run outcome, error | Tape's end rule, Runs | `run_end` `ok`/`error` | none |
| Cost | Totals, Tape, Signal, Runs | `meta.cost_usd`, `meta.live.cost_usd`, `runtime.last_run.totals.cost_usd` | a call may report none: `unpriced` (§3.3) |
| Time and cached input of each agent turn | Signal, the Runs clock | the transcript has the times; `turn_tokens` has each turn's input only | **`turn_started_at` and `turn_cached_tokens`** in `meta.raw` and `meta.live` (#955) |
| Usual tokens and cost of a phase | Signal | run history, per step | **a sum per phase in each record**, each pass counted once; a record's steps are capped (§2.2) |
| Stored values: size, reference | Store | each node's `value` and path in the state; `state.input` | osi counts the bytes |
| Files the run wrote | Store | the `write` and `edit` calls in the agents' transcripts | **no lines changed per file**; files written by shell commands are not seen |
| Calls out | Store | the steps whose provider is HTTP, a database or MCP; §2.4 has the keys | **a Postgres step's server**: it isn't in the state |
| Usual tokens and time per step; usual total and wall time | Tape, Signal, Runs, totals, ETA | run history (`history.rs` records `tokens_sent`/`tokens_received` and timing per step) | a median-of-tokens query beside the p50/p90 times; whether a phase did work (§2.3); the ETA from the phases' usual times (§3.5) in place of the whole run's (#649) |
| Engine, version, pid | header, Run Started | `run_start` (`engine`, `pid`, `orchestration`) | none |
| Config file | the registry | known to osi when it launched the run | **not in `run_start`**: add `config`; the registry below carries it for attached runs |
| Exit code of a failed tool | Tape result | `meta.exit_code` | **empty** on a failed step in the `lanes/` fixture; the code is only in the text of `meta.error` |
| What an agent said before each tool call | Tape, under a running agent | the transcript (`reply`, then `tool_start`) | osi keeps only the last reply |
| Phase track, lanes and ETA of every run | Runs | the Flow's model (§2.3) | built today for the open run only |

### 7.2 Finding runs (Runs)

Three sources, most trusted first; with nothing running, Runs says where it looked. The earlier runs come from osi's run
history.

1. **Run registry.** When osi launches or attaches to a run it writes one small file,
   `${XDG_RUNTIME_DIR:-~/.local/state}/osi/runs/<run_id>.json`, and removes it when the run ends. An entry whose `pid`
   is dead is pruned on read. Runs needs a finished run's entry to **stay**, with its end time and outcome, until the
   run is dismissed: `x` removes one, `X` every finished one. osi starting again reads them back. Engines need no
   change for this; an engine that writes its own entry at `run_start` would make runs started without osi visible
   too.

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
like that. The list refreshes every two seconds while Runs is open.

---

## 8. From the shipped TUI to this design

| | Shipped (`DESIGN.md` §6.3, §6.3a–d) | This design |
| --- | --- | --- |
| Screens | `0` Overview (phase strip, now pane, time, flow and cost cards), `1` Time, `2` Flow (indented tree, selected and story panes), `3` Cost (treemap, largest stores) | `0` Tape, `1` Signal, `2` Flow as a track with the running phase opened below it, `3` Store; plus Runs, in place of Select, All and the Combined Signal. osi opens on the Flow |
| Header line | scope trace, document, ♥, state, elapsed, clock, ETA | `osi  demo.yml · ● Running 3.6s`, chip, clock; the ETA, effects and tokens live in the Totals row |
| Where the overview's cards went | header and overview | Tape (the phases and their times), Flow (what runs now), Totals row (effects, tokens, cost, ETA), Flow's Story pane (decisions, failures), beside the Signal's chart (peak, rate) |
| Layout splits | golden section 62/38 | main pane 62–64 % wide; detail beside, Now or Story below |
| Sizes | 100×30 three panes, 80×20 two, below that one column | §5: 120×30 primary, 80 one pane, 60 Tape only |
| Token figure | token bar with totals and the in-flight line | time, tokens and cost columns, and the difference from usual on `t`; what a running prompt has received stands on its own row |
| Keys | §4's second paragraph | §4's table; `t` moves from theme to the Tape's usual view, the Flow's timeline and the Runs clock, theme cycling to `T` |
| Attach | `osi watch <dir>` | kept; plus Runs on a bare `osi` and the registry |

The render model stays `oscilloscope-core`'s: `render.rs` rows and header, `screens.rs` screens, `flow.rs`,
`treemap.rs`, `time.rs` feed the new screens; only `tui.rs` draws. The `.mock` frames in `frames/` are
plain-text goldens for the new screens at their sizes once the widgets exist.

---

## 9. Open decisions

1. **The scope icon.** The shipped header starts with the animated braille trace (issue #535); the frames start
   with the `osi` word. Proposal: the trace takes the word's cells while animation is on and the word returns
   under `--no-animation`.
2. **Token unit from history.** Settled by §2.1: the Tape has no token bar, so it needs no unit.
3. **Lanes beyond three.** Settled by §2.3: parallel sections open downward, a row per lane however many there are, and
   what doesn't fit is counted in the lane's last row. There is no band and no key to open one.
4. **Preview rows.** Settled by §2.1: off to begin with, `p` shows them.
5. **Run colours in the Combined Signal.** Settled by §2.5: a run is a lane of its own on the Runs clock and needs no
   colour.
6. **More tiles than fit.** Settled by §2.5: there are no tiles; blocks fold, then the last runs into `+ N more`.
7. **Where `osi watch` runs show up.** As runs like any other on Runs (they have a registry entry once watched).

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
| `tape--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: the record so far in `build`, eight prompts running |
| `tape--verify--187x61` | the same run in `verify`: one agent running alone, its tool calls under its row |
| `tape--ended--187x61` | the same run after it ended: ten phases, one handled failure |
| `signal--normal--120x30`, `--80x24` | the trace at 3.6 s |
| `signal--long--187x61`, `--120x30`, `--80x24` | `design/fixtures/long`: a dozen prompts (50 to 19,500 t) and sleep tools in one loop of four passes, the run strip 232 s in |
| `signal--ended--187x61` | the same run after it ended |
| `signal--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: input per minute over the run, the ledger by phase with `build` open, the biggest calls |
| `signal--verify--187x61` | the same run in `verify`: one agent running alone, `build` opened in the rows to spare |
| `signal--finished--187x61` | the same run after it ended: no `Ahead`, the cost without `≥` |
| `flow--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: ten phases on one track, `build` opened below it, two repositories with their files four at a time |
| `flow--check--187x61` | the same run in `check`: three branches, two of them with a row per repository and its calls |
| `flow--verify--187x61` | the same run in `verify`: one agent running alone, and the `ahead` table |
| `flow--timeline--187x61` | the same run after it ended, against time (`t`) |
| `store--normal--120x30`, `--80x24` | tokens by store at 3.6 s |
| `store--build--187x61`, `--120x30`, `--80x24` | `design/fixtures/lanes`: the values stored by phase and step, the newest one whole beside them; below them at `--80x24` |
| `store--verify--187x61` | the same run in `verify`: `check` opened down to its failed step, with its error |
| `store--ended--187x61` | the same run after it ended: a JSON list whole |
| `runs--five--187x61`, `--120x30`, `--80x24` | five runs of the `lanes/` document on one clock: three running, one ended, one failed; at `--187x61` ten earlier ones |
| `runs--one-running--187x61` | one run going, opened to its calls, and three finished |
| `runs--clock--187x61` | the five runs as lanes against time (`t`), with their input per minute |
| `select--normal--120x30`, `--80x24` | six running orchestrations |
| `select--empty--80x24` | nothing running; the project's five finished demo runs |
| `all--tape--180x48` | six tiles, 3 × 2, on Tape |
| `all--signal--180x48` | the same six on Signal |
| `all--combined-signal--180x48` | every run on one trace |

The `tape--*` frames not from `design/fixtures/lanes`, `signal--normal`, `signal--long`, `signal--ended`,
`store--normal`, `select--*` and `all--*` show the osi that ships today.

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
