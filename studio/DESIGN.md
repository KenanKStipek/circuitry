# Circuitry Studio: design

The Studio is a desktop app for macOS, Linux and Windows where you write a Circuitry document, run it, see why it did what it did, and change it.

Status: being built. [Stages](#stages) says what comes when. The pictures are drawings; the run in them is a real one.

- [What it is, and what it isn't](#what-it-is-and-what-it-isnt)
- [Screens](#screens)
- [Family: what it shares with osi](#family-what-it-shares-with-osi)
- [Themes](#themes)
- [The engine: electricity](#the-engine-electricity)
- [Parts](#parts)
- [Safety](#safety)
- [Platforms](#platforms)
- [Quality](#quality)
- [Stages](#stages)

## What it is, and what it isn't

It closes the loop for whoever writes the document: write, run, see why, change.

- **The file is the truth.** A document stays a plain YAML file in the user's folder. The drawing is a view of it, laid out by fixed rules. Nothing about the drawing is stored in the file.
- **Every change is a small text edit.** Whether it is typed, made in the drawing or proposed by a model, it touches only the lines it is about. Comments, order and formatting stay.
- **No hidden prompts.** What was sent to a model, and what came back, is one click away from the step.
- **No account, no cloud, no telemetry.** Runs use the user's engine, config and keys.
- **Nothing moves unless something happened.** A local model gets the machine.
- **It isn't osi's replacement.** osi watches runs in a terminal. Both see the same runs.

## Screens

The window has a top bar (name, document, run, status; the tabs; one main button), the screen, a line with the totals, and a line with the keys. Each pane has its title in its border.

| Key | Screen | Question |
| --- | --- | --- |
| `0` | Runs | Which runs are there, where is each, when does it end? |
| `1` | Write | What does the document say, and is it right? |
| `2` | Flow | What is running, what is next, and why? |
| `3` | Store | What has the run written? |
| `4` | Compare | Where did two runs part? |

osi's Tape and Signal have no screens of their own. What they answer is always in view: the timeline and the story say what happened when, and the outline's numbers switch between time, tokens and cost.

### Write

![Write](design/write.png)

- **Files:** the folder's documents, prompt files and tests. **Document:** the outline, one row for each step.
- **Text:** the editor. **Flow, as written:** the drawing of the same text. Selecting a step in the outline, the text or the drawing selects it in all three.
- **Problems** show under their line while typing, in `cof check`'s words, with a fix where there is a clear one. The top bar counts them. The check of the text in the editor is instant; what needs the disk (documents it uses, prompt files, tools that must be installed) follows within a second.
- **Completion** knows the document's own names (`prime.patch.value`), and the values of the latest run. For a step with a tool it knows the tools, their parameters by `mode`, and the values of these.
- **Saving** is explicit. Running saves first. A file that changed on disk is reloaded when there are no edits, and otherwise the Studio asks; it never overwrites a change that it hasn't shown.
- **Step:** what the selected step reads, who reads it, and what it did in the latest run.

### Flow

![Flow](design/flow.png)

- The run is drawn on the document that made it. A loop shows its passes against its limit, a decision its answer, a reflector the steps that the model wrote, marked as the model's.
- **Following** is on at the start: the selection goes with the work. Moving by hand turns it off, `f` turns it on again.
- **Step:** status, model, tokens, cost, and tabs for the prompt, the reply (as it is written), what it read, and the record in the state.
- **Decision:** for an `if`, a `while` or a reflector's `done`: the question, what the model read, its answer in each pass, and what would have happened otherwise.
- **Timeline:** every call as a bar, to scale. **Story:** decisions, failures and reports.

![A decision](design/why.png)
![A plan the model wrote](design/plan.png)

### Store

![Store](design/store.png)

Every value of the run's state: who wrote it, when, how big, and how to use it in another step.

### Runs

![Runs](design/runs.png)

The runs that osi would show, whether the Studio, osi or a terminal started them, and the documents opened lately. A new document starts here.

### Try one step, go on from here, compare

![Try one step](design/try.png)
![Go on from here](design/go-on.png)
![Compare](design/compare.png)

- **Try one step** runs one step, and the decision right after it, on the input it had in a run, with one or more models side by side.
- **Go on from here** starts a new run from a step of an earlier one, with a value changed or a reply replaced. What came before is reused. The earlier run is never changed.
- **Compare** sets two runs side by side by structure: the same up to a step, then different. A run can be kept as a test that replays its replies, so it needs no model.

## Family: what it shares with osi

- **Screens and keys.** `2` is the Flow and `3` the Store in both. `esc`, `enter`, `f`, `y`, `T` and `?` do the same.
- **Signs:** `●` running, `✓` done, `✗` failed (in the warning colour when it was handled), `·` not yet, not taken or skipped, `◆` a decision, `⟳` a loop, `■` start and end, `▸` a report, `▲` a warning. Every sign has its word beside it or in its tooltip; colour is never the only difference.
- **Numbers** come from `oscilloscope-core` (`format.rs`): `369 t`, `18.0 kt`, `6m12s`, `≥$0.40` while a cost can still grow, `~24s` for the usual, `—` for what isn't known. Nothing is guessed.
- **Words:** run, phase, step, pass, decision, report, usual. Not `iter_1`, but `pass 2`, or the item's own name.
- **Type:** a proportional typeface for prose and labels, a monospaced one for names, values and numbers. Titles and buttons in Title Case, as in osi; the document's own names exactly as written.

## Themes

![Themes](design/themes.png)

- The Studio has osi's named themes. The default is Catppuccin Mocha, the one that osi's screens were designed in.
- **One set of roles.** Every colour in the Studio is one of osi's roles (`background`, `bg_inset`, `text`, `accent_primary` for running, `accent_secondary` for decisions, `status_done`, `error`, `warning`, ...) or a mix of two of them. There are no other colours in the code, so a theme changes everything. Text on a filled button or tab takes whichever of the theme's colours reads better there, at a contrast of at least 4.5.
- **Your own themes** are files, one for each theme, in the folder `themes` of Circuitry's config folder. osi reads the same files. A theme may name another one as its base and change only some roles. The Studio can make a copy of a theme and change its colours, with the whole window as the preview, and says which text is hard to read then (WCAG 2.2: 4.5 for text, 3 for signs and borders), with the nearest colour that isn't.
- The Studio can follow the system's light and dark, with a theme for each.

## The engine: electricity

Runs are done by `electricity`, the Rust runner: it starts in milliseconds and needs no Python.

- **It is the user's own.** The Studio starts the `electricity` command that is installed on the computer, as its own process. It can be used from a terminal just the same, and osi can watch its runs, whoever started them.
- **Installing the Studio installs electricity.** Each installer brings the matching build along. If there is none on the computer, the Studio puts it where a terminal finds it. If there is an older one that the Studio put there, it is updated, once no run goes that the Studio started. One that somebody else put there is never replaced without asking.
- **What electricity can't run yet** is said in the Write screen, under the line that has it, and once in the window before a run: "This one runs with cof. electricity doesn't have these tools yet: `pdf_extract`, `python_eval`". It is no mistake and doesn't look like one. The window also says it of what the document uses (what unfolds names that document: "`parts/read.yml`: extracted") and of what only the config of the run has: all that electricity refuses before the first step, and nothing that it doesn't. If `cof` is installed, the main button runs the document with it; if not, that comes first, with what to do. The top bar always names the engine of a run.
- **A run is a process of its own.** A crash or a tool that hangs can't take the window down. Closing the window leaves a run going. Quitting asks when a run is going: leave it running, or stop it.
- **A run's files** (events, live state, result) are in a folder of its own under Circuitry's state folder, readable only by the user, and the run is listed in osi's registry.
- **Stopping** asks the engine to stop, so that `finally:` runs and the state is saved. A second press ends it at once.
- **The environment.** An app that is opened from the Dock or a menu doesn't get what a shell's profile sets. On macOS and Linux the Studio asks the user's login shell once for its environment, with a time limit, so that `PATH` and keys are the same as in a terminal. Values are never shown or logged.

## Parts

```
studio/
  crates/studio-core/    everything except the window, tested by itself
  app/src-tauri/         the Tauri shell: commands and events, as thin as possible
  app/src/               the page: SolidJS 2, Tailwind 4 with daisyUI 5, UI SDK, CodeMirror 6
  design/                the drawings
```

- **`studio-core`** (Rust, no window code): folders and files, checking and outlining a text, starting and following runs, reading finished ones, themes, settings, finding and installing the engine. It builds on `oscilloscope-core` (engines, runs, numbers) and `electricity-compiler` (check and outline).
- **The shell** turns `studio-core` into commands and events. Their TypeScript types are generated from the Rust ones (`tauri-specta`), and CI checks that they are current.
- **The page** holds what is on screen and nothing else. It never reads a file or starts a process.
- **The drawing** is our own SVG, laid out by a pure function from the outline: phases go down, the steps of a chain go across and wrap, branches of a tree stand side by side. The same document always gives the same drawing.
- **While a run goes,** the core reads its files ten times a second, as osi does, and sends the page only what changed. Clocks tick in the page.

## Safety

- **Opening never runs anything.** Opening a folder or a document only reads.
- **The first run of a document asks,** when it needs more than calling a model: which commands, files, network or environment it will use, in the words of `cof trust`. It also shows what the document sets for its own run and `cof trust` would mark in a project’s config, such as the program of an adapter or the address that prompts are sent to, with the value, and it names the documents it uses that aren’t found or can’t be read. The answer holds until the document changes in any of that. A document from a library has an answer of its own, for its bytes as they are: the one that `cof trust`, `cof run` and electricity share.
- **What a model wrote is text.** Prompts, replies and values are shown as text, or as Markdown without HTML. Nothing in them is loaded, and a link opens in the browser only when it is clicked.
- **The page has no powers of its own:** a strict Content-Security-Policy, no remote content, and only the commands that the shell declares for this window. A command takes a file of the open folder or a known run, never any path.
- **Secrets** are never read for display. Settings hold no keys.

## Platforms

| | Package | Where `electricity` goes |
| --- | --- | --- |
| macOS 13 and later, Apple silicon and Intel | `.dmg` | `~/.local/bin`, at the first start |
| Windows 10 and later, x86-64 and Arm | installer (`.exe`) for the current user | `%LOCALAPPDATA%\Programs\Circuitry\bin`, added to the user's `Path` |
| Linux, x86-64 and Arm | `.deb`, `.rpm`, `.AppImage` | `/usr/bin` from the packages; `~/.local/bin` from the AppImage, at the first start |

Each package holds the `electricity` of the same release. At its start the Studio updates the one that it put there, and says once which line a shell needs that doesn't look in `~/.local/bin`; it never edits a shell's files. Removing the Studio removes what it brought, as far as the system has a way for that. [docs/studio.md](../docs/studio.md) is the page for whoever installs it.

Keys follow the system: `⌘` on macOS is `Ctrl` elsewhere. Paths, line endings and process handling are tested on all three.

## Quality

- `studio-core`: unit tests, snapshots of outlines and run views from recorded runs, on all three systems.
- The page: Vitest for the layout and the state, Playwright against a stand-in for the core in Chromium and WebKit, with pictures compared for the main screens in a dark and a light theme.
- The app: built on all three systems for every change, started in CI, and driven once through open, check, run and stop on Linux and Windows.
- The packages: each is installed, started, used from a new terminal and removed again on its own system, for every release and for a change of what they are made of.
- Accessibility: everything works from the keyboard, focus is always visible, the drawing has a text equivalent (the outline), and a run's changes are announced politely.
- Speed: a check while typing under 10 ms for a document of 1,000 lines; no work in the page while nothing changes.

## Stages

Each can be used by itself.

1. **Write and watch.** Open a folder; text and drawing; problems; run and stop; Flow, Store and Runs; themes; installers with electricity.
2. **Change.** Try one step, go on from here, keep a changed prompt.
3. **Draw and ask.** Change the document in the drawing, or by asking a model; both as small text edits that are shown before they are kept.
4. **Compare and keep.** Two runs side by side; tests from runs.
5. **Open it up.** The library, with its consent screen; the Studio's own MCP server, so that agents can use it; signed packages and updates.
