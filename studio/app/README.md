# The Studio's app

Circuitry Studio's window: a [Tauri](https://tauri.app) shell in `src-tauri/`, and a page in `src/` (SolidJS 2, Tailwind 4 with daisyUI 5, [UI SDK](https://ui-sdk.dev) for behavior). What the app knows and does without a window is in `../crates/studio-core`. [The design](../DESIGN.md) says what it will be.

So far it has the frame (tabs, panes, commands, help, menus) and the themes, and its core can start, stop and follow runs. The screens are empty, and there is nothing to install yet.

## Building it

You need Node 24, [pnpm](https://pnpm.io) and stable Rust, and on Linux `libwebkit2gtk-4.1-dev`, `libgtk-3-dev` and `librsvg2-dev`.

```sh
pnpm install
pnpm tauri dev                 # the app, following your changes
pnpm tauri build --no-bundle   # the app, in ../target/release
pnpm dev                       # only the page, in a browser
```

In a browser a stand-in answers for the app, with recorded themes and runs. `?platform=windows` in the address shows another system's keys, and `?theme=nord` another theme.

|                          |                                                                                                                                                |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `pnpm verify`            | format, lint, types, unit tests, build                                                                                                         |
| `pnpm test:browser`      | the built page in Chromium and WebKit, under the app's own Content-Security-Policy; `pnpm exec playwright install chromium webkit` once before |
| `cargo test --workspace` | the core and the shell, from `studio/`, after `pnpm build`                                                                                     |

## Where things are

- **`src/commands/commands.ts`** is the one table of what a person can do. The keyboard, the command palette, the native menu, the key line and the help sheet are made from it.
- **`src/themes/theme-vars.ts`** puts a theme's colors on the page as `--c-<role>`, under osi's names for the roles. `styles.css` uses only these, and mixes of two of them. A test fails for any other color.
- **`src/core/core.ts`** is everything the page asks of the app. `tauri-core.ts` answers with the app's commands, `stand-in-core.ts` stands in for them. `bindings.ts` and the `recorded-*.json` are written by the Rust tests: `UPDATE_BINDINGS=1 UPDATE_RECORDED=1 cargo test --workspace`.
- **`src/core/run-changes.ts`** applies what changed in a run or in the list of runs. The app sends each of them whole once, and then only its changes, at most ten times a second.
- **`src/kit/`** has the parts that any page needs: buttons, dialogs, tabs, messages, and acting on mouse down. A control marked `data-press="off"` waits until the mouse button comes up.
- **`tests/pictures/`** has what the screens look like on Linux. When a change of the look is meant, take the new pictures from the failed CI run (`studio-pictures`).

## Runs

The core starts the `electricity` that is installed, or `cof` when it is asked to, with the environment of the person's own shell. A run is a process of its own and goes on when the window closes. Its files are in a folder of its own, `~/.local/state/circuitry/studio/runs/<run>`, which only that person can open, and it is in osi's registry and history, so `osi` lists and watches it too. The latest 200 are kept (`keep_runs` in the settings). Runs that something else started are only read, never stopped or deleted.

The tests play the runs in `../crates/studio-core/tests/runs`. `python studio/scripts/record-runs.py <electricity>` records them again, with replies from a file, and `UPDATE_RECORDED=1` then writes what the page gets. The tests that start a run do so only with `STUDIO_TEST_ELECTRICITY=<path of an electricity>`, each with a home folder of its own.

## What the page may do

The page can't read files, start programs or load anything from the network. `src-tauri/build.rs` names the app's commands, `src-tauri/capabilities/main.json` allows them for the main window, and `src-tauri/tauri.conf.json` has the Content-Security-Policy. A folder, the files of a run and the `electricity` to use are only chosen in the system's own dialog; the page names a document by its path in the open folder, and a run by its id.

`circuitry-studio --version` prints the version. `circuitry-studio --smoke` opens the window, waits until the page is ready, and ends with exit code 0.

## The window on each system

On macOS the system draws the window's buttons over the page's top bar, which leaves room for them. Windows and Linux keep the system's own title bar and menu bar above it.

Settings are in `studio.json` beside Circuitry's own `config.json`. The window's size and place are kept in the app's own data folder.
