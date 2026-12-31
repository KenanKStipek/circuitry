# The Studio's app

Circuitry Studio's window: a [Tauri](https://tauri.app) shell in `src-tauri/`, and a page in `src/` (SolidJS 2, Tailwind 4 with daisyUI 5, [UI SDK](https://ui-sdk.dev) for behavior). What the app knows and does without a window is in `../crates/studio-core`. [The design](../DESIGN.md) says what it will be.

So far it has the frame (tabs, panes, commands, help, menus), the themes, with those that you make yourself, the Write screen (a folder's files, and a document as text, as an outline and as a drawing), and the screens for runs: Runs, Flow and Store. It starts and stops runs, says which model they have, lets you choose another one, and asks first what there is to ask. It shows the questions of runs, and answers them. It tries one step of a run again with another prompt or model, keeps the prompt, and starts a new run from a step of an earlier one. The Compare screen is empty.

## Building it

You need Node 24, [pnpm](https://pnpm.io) and stable Rust, and on Linux `libwebkit2gtk-4.1-dev`, `libgtk-3-dev` and `librsvg2-dev`.

```sh
pnpm install
pnpm tauri dev                 # the app, following your changes
pnpm tauri build --no-bundle   # the app, in ../target/release
pnpm dev                       # only the page, in a browser
```

In a browser a stand-in answers for the app, with recorded themes and runs, and a folder that is only in memory. It can't read a document: for a text that isn't recorded it answers as for the recorded one that is most like it. A test changes the folder's files as another program would, with `studioDisk` on the page's window, and the files of your own themes with `studioThemes`. `?platform=windows` in the address shows another system's keys, and `?theme=nord` another theme. `?drawing=learn/loop` shows the drawing of a recorded document: any of the bundled ones, or of those in `../crates/studio-core/tests/drawings`. `?drawing=issue&run=review` has a run on it (`plan` and `ended` are later moments of the same run). A run that is started there is a recorded one, played at the speed it had: `?speed=10` plays it faster. With `?needs=yes` a document needs commands and the network (`many` and `long` ask for a lot, or with a very long name), with `?unsupported=yes` electricity can't run it (`many` has more reasons, with `used` a document that it uses has the reason, and `?cof=none` or `?cof=old` has no `cof` for it, or one that is too old), and with `?picture=yes` every value in the Store names a picture. With `?menu=first` the menu takes its keys before the page hears them, as the native one can. Of tries it has those of `review` in the second pass of `issue`, and the run that goes on there: with `?tries=yes` two are over, as in `design/try.png`, with `?failed=yes` the one with `qwen4` fails, with `?notes=yes` there is something to say yes to before a start, and with `?prompt=file` the prompt is in `prompts/review.md`, which a test puts there. Of models it has a few of each kind: with `?ollama=off` Ollama isn't running, with `?folder=pi` the folder's settings name a model of `pi`, with `?steps=2` two steps name their own, with `?agents=slow` the coding agents never answer, and with `?leaves=yes` the document ran only on this computer so far. With `?silent=yes` the model of the second `review` says nothing any more. With `?asks=yes` a run of `release.yml` waits at each of its three questions until somebody answers, and its step `page` has a form in Write; with `?asks=all` two runs of a terminal wait, too, that nothing but their question is known of. `?form=every_kind` shows one form alone: any of those in `../crates/studio-core/tests/forms/forms.yaml`, or `big` for one with 100 fields, 1,000 options and a text of 200,000 characters.

|                          |                                                                                                                                                |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `pnpm verify`            | format, lint, types, unit tests, build                                                                                                         |
| `pnpm test:browser`      | the built page in Chromium and WebKit, under the app's own Content-Security-Policy; `pnpm exec playwright install chromium webkit` once before |
| `cargo test --workspace` | the core and the shell, from `studio/`, after `pnpm build`                                                                                     |

## Where things are

- **`src/commands/commands.ts`** is the one table of what a person can do. The keyboard, the command palette, the native menu, the key line and the help sheet are made from it.
- **`src/themes/theme-vars.ts`** puts a theme's colors on the page as `--c-<role>`, under osi's names for the roles. `styles.css` uses only these, and mixes of two of them. A test fails for any other color.
- **`src/themes/own-themes.ts`** has all themes, and the one of your own that is being changed. What a theme looks like, with the roles that follow others, is worked out by osi's own code in `oscilloscope-core::theme`; the page only asks. `contrast.ts` lists every pair of colors in which something is read, and finds the nearest color for one that is too weak. `tests/contrast.spec.ts` looks at every text on every screen, and fails for a pair that isn't in the list: put a new one there.
- **`src/core/core.ts`** is everything the page asks of the app. `tauri-core.ts` answers with the app's commands, `stand-in-core.ts` stands in for them. `bindings.ts` and the files `recorded-*.json` are written by the Rust tests: `UPDATE_BINDINGS=1 UPDATE_RECORDED=1 cargo test --workspace`. After a change to a bundled document, or to what `inspect` says of one, write them again.
- **`src/core/run-changes.ts`** applies what changed in a run or in the list of runs. The app sends each of them whole once, and then only its changes, at most ten times a second. A try is always sent whole.
- **`src/drawing/`** is the drawing of a document. `layout.ts` says where everything is: a pure function of the outline, a width and, for a run, the steps that a model wrote. `Drawing.tsx` shows it, and takes a run as an `Overlay` (`overlay.ts`). `snapshots/` has the layout of every recorded document as text; `pnpm exec vitest run src/drawing -u` writes them again after a change that is meant. The widths of letters in `src/test/font-widths.json` are the typeface's own; `tests/font-widths.spec.ts` says how to renew them.
- **`src/write/`** is the Write screen. `writing.ts` has the open files, and what is known of the document: the core reads the text 120 ms after the last key and checks it, with what is on the disk, after a second. What only that check can tell (a file that isn't there, the steps of a document that is used) stays until the next one. A document is checked again when it is shown, after a file was saved, and when one of the folder's files changed on the disk. `found.ts` keeps what the core found (steps, problems, what is read) in the editor's state, where its places go along with the edits until the next answer. `editor.ts` puts the editor together; `completion.ts`, `paint.ts` and `steps.ts` are pure functions for it. What is offered comes from the core's `vocabulary`: the keys from the schema, and each tool's parameters from the table that the check goes by. `yaml-place.ts` says which mappings a place is in, for lines below each other as for braces in one line, also half written; `tool-params.ts` says which parameter comes first. The recorded vocabulary has all tools, but the parameters of only a few: `RECORDED_TOOLS` in `../crates/studio-core/tests/recorded_documents.rs`. The colors of the text are in `editor.css`.
- **`src/runs/`** is everything about runs. `watching.ts` has the list of runs and the run that is open, for all screens: it hears the news, follows the work, and asks for the step that is selected. `on-document.ts` says where a run is on its document, and what the drawing shows of it. `clock.ts` has the one rule for a clock that goes, which is tested against times that the core wrote.
- **`src/models/`** is the model of a run. `ModelList.tsx` is the one list to choose from: before a run, for a try, and in the settings. `models.ts` puts its groups together, and asks the coding agents once, in the background. `words.ts` says what a run has and where that comes from.
- **`src/flow/`** is the Flow screen. `outline-rows.ts`, `lanes.ts` and `places.ts` are pure functions of the run: the outline with its numbers, the bars of the timeline, and which step or decision a bar or a line of the story leads to. The other files show them, and what is known of a step, a decision or a plan. While a run goes only what changed is drawn again; a test in `tests/flow.spec.ts` watches that.
  A run that goes on in an earlier one has `goes-on.ts` for what is said of it, `TwoRuns.tsx` for the timeline of both, and `OwnValuePane.tsx` for the value that a person gave it.
- **`src/questions/`** is the question of a run. `FormView.tsx` draws a form from its data alone, with the fields in `Fields.tsx`; `form-state.ts` has what is written in it. The page judges nothing: what is asked, and what is wrong with an answer, the core says after each change, with the code that the run checks the answer with. `answering.ts` has the open questions for all screens, and keeps a begun form while others are shown. `previewing.ts` and `FormPreview.tsx` are the form in Write. The buttons of a form are `FormButton`s, for WebKit goes to no other one with Tab.
- **`src/trying/`** is the view for trying one step, over the screen that it was opened from. `trying.ts` has the step, its tries, and the text that is typed for each step, also while the view is closed. `prompt-editor.ts` is the editor, with the difference from the prompt that ran. `TryDialogs.tsx` is the one dialog for what there is to say before a try or a new run. While replies are written the prompt isn't drawn again; a test in `tests/trying.spec.ts` watches that.
- **`src/store/`** is the Store screen: every value that the run has written, in the order of the document, and the selected one whole. The core searches, in whole values. A picture that a value names is read only when somebody clicks, and only from the folder that the run works in.
- **`src/kit/`** has the parts that any page needs: buttons, dialogs, tabs, messages, and acting on mouse down, a JSON tree, and Markdown. `read-markdown.ts` reads what a model wrote; it knows no HTML, and only `http` and `https` links. A control marked `data-press="off"` waits until the mouse button comes up.
- **`tests/pictures/`** has what the screens look like on Linux. When a change of the look is meant, take the new pictures from the failed CI run (`studio-pictures`).

## Runs

The core starts the `electricity` that is installed, or `cof` when it is asked to, with the environment of the person's own shell. A run is a process of its own and goes on when the window closes. Its files are in a folder of its own, `~/.local/state/circuitry/studio/runs/<run>`, which only that person can open, and it is in osi's registry and history, so `osi` lists and watches it too. The latest 200 are kept (`keep_runs` in the settings). Runs that something else started are only read, never stopped or deleted.

The run's folder also has the texts that the run began with: `document.yml`, and `used-<n>.yml` for each document that it uses and that can be found before it runs. `run.json` says whose text each one is, which steps ran it, and the hash that the engine writes in the state. So the steps and the questions of a used document are those of the run, also after a restart and when the files have changed or are gone. `run_reader.rs` compiles the run's plan from them, with osi's code, and `run_document.rs` puts their steps into the `use` steps. A step that only the run has, as in the text of an `inline:` or in a model's plan, has a row without a `step`, and the page shows it at the nearest step around it (`placeOfRow`).

An engine reads the disk, and what is typed is in the page. So before anything starts, `saveUsed` in `src/studio.ts` asks the core which of the files that aren't saved it reads (`../crates/studio-core/src/runs/unsaved.rs`), and saves them. Of a document that isn't saved the core tells first, and only of that: what else is read depends on its text, so it is asked again once that is saved. Where only the run knows what it reads, the window before it names the files that aren't saved.

The tests play the runs in `../crates/studio-core/tests/runs`. `python studio/scripts/record-runs.py <electricity>` records them again, with replies from a file, and `UPDATE_RECORDED=1` then writes what the page gets. The tests that start a run do so only with `STUDIO_TEST_ELECTRICITY=<path of an electricity>`, each with a home folder of its own.

### The model of a run

`../crates/studio-core/src/run_model.rs` is the one place that says which model a run is started with. What was chosen for the document goes to `--adapter` and `--model`. The Studio's own default goes to `CIRCUITRY_ADAPTER` and `CIRCUITRY_MODEL`, and only if neither the document, nor the folder's trusted settings, nor the person's environment names a model or an adapter. What the page shows comes from the engine's own code for the settings, with the same arguments and variables, and the tests compare it with the `effective_settings` of runs on both engines. `models.rs` knows the adapters, and which of them are on this computer.

### The question of a run

A run that waits for a person has its question in a folder that all programs of that person share; [the page of `ask`](../../docs/plugins/ask.md#who-can-answer) says where. The crate `electricity-ask` reads it and answers, for the Studio as for the engine. `../crates/studio-core/src/questions.rs` watches it for all runs on this computer, and `runs/asked.rs` puts the questions together with the runs that the Studio knows. `answer_form.rs` makes the form for the page and the answer from what was written in it, and `form_preview.rs` the form of a step that is being written. An answer that was begun is in `~/.local/state/circuitry/studio/answers`, which only that person can open, and goes with its question. The shell's `attention.rs` has the number on the app's icon.

### Trying a step, going on, and keeping a prompt

All three begin with a row of a run, and `../crates/studio-core/src/runs/` has them. The first two are ordinary runs of the engine, which has to be 0.4.0 or newer, with the earlier run's state: `--state`, with `--from` and `--until` or with `--set`, and `--as` for a changed text.

- **A try** (`tries.rs`) runs one step again, and the question right after it, with another prompt or another model. Its text is a copy of the document that ran, with that one edit, and its folder is `tries/<try>` in the run's own. It is in no list, and goes when it is closed, or with its run. A try of a run that something else started is in `~/.local/state/circuitry/studio/tries`. At most four go at once, and each starts from the run's own state, never from that of another try.
- **Going on** starts a new run at a step: with the step run anew, with a value that a person wrote, or with the reply of a try. What the earlier run did isn't in the new one's totals: `from.reused` has it.
- **Before either**, `before_try` and `before_go_on` tell what there is before any run, and what the engine's own code (`electricity_vm::rewind`) says of the place: what is reused, what runs again though nobody asked for it, what a `finally:` has cleaned up since and will run again after a try (also one of a used document, or of a plan that a model wrote), what a tool will do, which tools a group can run (also in a branch that didn't run), and which files can be written over. A change of the document since the run is said, too, and so is one of a file with a prompt: the run's checksum covers both. Each has a key, and nothing starts without a yes to all of them.
- **Keeping** (`keep.rs`) writes nothing. It takes the texts that are open in the editors and gives them back with the new prompt or model in them, so that the Write screen can undo it. `keep_prompt.rs` makes the edit, reads the text again, and refuses when anything else in it would be different.

`design/try.png` and `design/go-on.png` are recorded in `../crates/studio-core/tests/from-a-step`, from the run `issue`. `record-runs.py` records them too: in place of `claude` and Ollama it has a program and a server of its own, which say what `start.json` has. The tests with `cof` as the engine need `STUDIO_TEST_COF=<path of a cof>`.

## Themes

Your own themes are the files that osi reads, in `~/.config/circuitry/themes/`; [osi's README](../../oscilloscope/README.md#your-own-themes) has their format. The folder is looked at once a second while the window can be seen, so a file that you change in an editor changes the window. The Studio writes a file only if it still is what was read last, and Delete moves it to the system's trash. Saving here writes a file without comments, so it asks first when there are some.

## What the page may do

The page can't read files, start programs or load anything from the network. `src-tauri/build.rs` names the app's commands, `src-tauri/capabilities/main.json` allows them for the main window, and `src-tauri/tauri.conf.json` has the Content-Security-Policy. A folder, the files of a run and the `electricity` to use are only chosen in the system's own dialog; the page names a document by its path in the open folder, and a run by its id.

`circuitry-studio --version` prints the version. `circuitry-studio --smoke` opens the window, waits until the page is ready, says which `electricity` there is, and ends with exit code 0.

## Packages

[docs/studio.md](../../docs/studio.md) is for the people who install them. `src-tauri/tauri.packages.conf.json` says what is in them, on top of `tauri.conf.json`: it is a file of its own because it names an `electricity` that has to be there, and a plain `cargo build` has none. That one goes into `src-tauri/binaries/`, with the target at the end of its name:

```sh
mkdir -p src-tauri/binaries
cp <an electricity> src-tauri/binaries/electricity-$(rustc --print host-tuple)
pnpm tauri build --config src-tauri/tauri.packages.conf.json --bundles dmg   # or nsis, or deb,rpm,appimage
```

Every package has `electricity` beside the Studio's own program, which is where the Studio looks for the one that it brought. `../crates/studio-core/src/own_electricity.rs` puts it in place, updates it once no run goes, and takes it away again; the installer on Windows calls the Studio for that, with `--install-electricity` and `--remove-electricity`.

`python ../scripts/try-package.py <package> <version>` installs a package, starts it, uses its `electricity` from a new terminal, and removes it. For a `.dmg` or an `.AppImage` all of that is in a scratch folder. The others it only tries in CI, where `studio-packages.yml` builds and tries all of them for a change of what they are made of.

## The window on each system

On macOS the system draws the window's buttons over the page's top bar, which leaves room for them. Windows and Linux keep the system's own title bar and menu bar above it.

Settings are in `studio.json` beside Circuitry's own `config.json`. The window's size and place are kept in the app's own data folder.
