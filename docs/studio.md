# Circuitry Studio

Circuitry Studio is a desktop app for macOS, Windows and Linux where you write a Circuitry document, run it, see why it did what it did, and change it. A document stays a plain YAML file in your own folder: the Studio shows it as text and as a drawing, and `cof`, `electricity` and `osi` work with the same file.

It is a preview, and it is being built: [its own README](../studio/README.md) says what there is so far. It has no account and no telemetry, and calls only the services that you configure.

- [Installing it](#installing-it): [macOS](#macos) · [Windows](#windows) · [Linux](#linux)
- [The first start](#the-first-start)
- [Writing a document](#writing-a-document)
- [Running a document](#running-a-document)
- [When a run asks you](#when-a-run-asks-you)
- [Trying one step, and going on from it](#trying-one-step-and-going-on-from-it)
- [`electricity` in a terminal](#electricity-in-a-terminal)
- [Where things are](#where-things-are)
- [Removing it](#removing-it)

## Installing it

These are the packages of the newest [release](https://github.com/KenanKStipek/circuitry/releases):

| System | Package |
| --- | --- |
| macOS 13 and later, Apple silicon and Intel | [`circuitry-studio-macos.dmg`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-macos.dmg) |
| Windows 10 and later | [`circuitry-studio-windows-x86_64.exe`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-windows-x86_64.exe), or [`-windows-aarch64.exe`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-windows-aarch64.exe) for an Arm processor |
| Debian, Ubuntu and what is built on them | [`circuitry-studio-linux-x86_64.deb`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-linux-x86_64.deb), or [`-linux-aarch64.deb`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-linux-aarch64.deb) for an Arm processor |
| Fedora, openSUSE and others with RPM | [`circuitry-studio-linux-x86_64.rpm`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-linux-x86_64.rpm), or [`-linux-aarch64.rpm`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-linux-aarch64.rpm) for an Arm processor |
| Any other Linux | [`circuitry-studio-linux-x86_64.AppImage`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-linux-x86_64.AppImage), or [`-linux-aarch64.AppImage`](https://github.com/KenanKStipek/circuitry/releases/latest/download/circuitry-studio-linux-aarch64.AppImage) for an Arm processor |

Each has a file with its SHA-256 beside it, with `.sha256` at the end. With both in one folder, `shasum -a 256 -c <that file>` on macOS and `sha256sum -c <that file>` on Linux say `OK`.

Each package brings [`electricity`](../electricity/README.md) along, the command that runs your documents.

**The app isn't signed yet**: no certificate says who made it. So macOS and Windows warn you before its first start. The next two sections have what they say, word for word, and how to open it.

### macOS

1. Open the `.dmg` and drag **Circuitry Studio** onto **Applications**.
2. Open it from there. macOS says:

   > **“Circuitry Studio” Not Opened**
   >
   > Apple could not verify “Circuitry Studio” is free of malware that may harm your Mac or compromise your privacy.

   Click **Done**, not **Move to Trash**.
3. Open **System Settings > Privacy & Security** and scroll down to **Security**. It says “Circuitry Studio” was blocked to protect your Mac. Click **Open Anyway**.
4. macOS asks once more: **Open “Circuitry Studio”?** Click **Open Anyway**, and give your password if it asks for it.

After that it opens like any other app. Apple describes the same steps in [Safely open apps on your Mac](https://support.apple.com/en-us/102445). A Mac that is managed by your employer may not let you do this.

### Windows

1. Start the installer. Windows says:

   > **Windows protected your PC**
   >
   > Microsoft Defender SmartScreen prevented an unrecognized app from starting. Running this app might put your PC at risk.

2. Click **More info**, and then **Run anyway**.

On a PC where **Smart App Control** is on, Windows blocks every app that it doesn't know and that has no certificate, and there is no exception for a single one. **Windows Security > App & browser control** says whether it is on. The Studio can't run there until its packages are signed. [Microsoft's page](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview) explains it.

The installer is for you alone and needs no administrator rights. It puts the Studio into `%LOCALAPPDATA%\Circuitry Studio`, and `electricity` into `%LOCALAPPDATA%\Programs\Circuitry\bin`, which it adds to your `Path`. A terminal that is already open has to be opened again to find it.

### Linux

```sh
sudo apt install ./circuitry-studio-*.deb   # Debian, Ubuntu
sudo dnf install ./circuitry-studio-*.rpm   # Fedora
sudo zypper install ./circuitry-studio-*.rpm   # openSUSE
```

The `.rpm` has no signature yet:

- `dnf` installs it, with the line `Warning: skipped OpenPGP checks for 1 package from repository: @commandline`.
- `zypper` says `Package header is not signed!` and asks `Abort, retry, ignore? [a/r/i] (a):`. Answer `i`.
- `rpm -i` refuses it with `does not verify: no signature`, unless you add `--nosignature`.

They need glibc 2.35 or newer and WebKitGTK 4.1: Debian 12, Ubuntu 22.04, and anything newer. `electricity` goes to `/usr/bin`, with its man pages.

The AppImage needs no installing. Make it executable and start it:

```sh
chmod +x circuitry-studio-*.AppImage
./circuitry-studio-*.AppImage
```

If it says `Cannot mount AppImage, please check your FUSE setup.`, put `APPIMAGE_EXTRACT_AND_RUN=1` in front of the command: it starts without FUSE then.

## The first start

The Studio looks for `electricity` and says at the end of its line of totals what it found, such as `electricity 0.4.0 in ~/.local/bin`:

- **There is none:** it puts its own in place, in `~/.local/bin` on macOS and with the AppImage. The other packages have already done it.
- **There is one that the Studio put there, and it is older:** it is updated. While a run is still going, the update waits until it has ended.
- **There is an older one that somebody else put there:** the Studio asks, and names both versions. If you keep yours, it doesn't ask again until there is something new to ask. A click on the line brings the question back.
- **There is a newer one:** it stays, and the Studio uses it.

Then open a folder that has Circuitry documents in it, or an empty one, and make a new document from one of the examples.

## Writing a document

While you type, the editor offers what fits at that place, and says beside each what it is for. Enter or Tab takes the selected one, and `esc` closes the list. `Ctrl+Space` opens it where nothing is typed yet.

- **Keys** of the document and of each type of step, and their values where there are only a few.
- **Paths** in a template or an expression, such as `prime.patch.value`, with what they held in the latest run.
- **Tools:** at `provider:` all that come with Circuitry, with what each one does. `only in cof` means that `electricity` doesn't have it, so that a document with it needs `cof` to run.
- **A tool's parameters:** under `params:` those that it needs and doesn't have yet come first, marked `required`, or `required, or …` where one of several is enough. Then come the others of the `mode` that you wrote, or of the one that counts without it. Last are those that wouldn't count here, with the reason: `only in search`, or `not with fields`. Each says what kind of value it takes, what it does, and its default.
- **A parameter's values,** such as each `mode` with what it does.

`params: {mode: read, path: notes.txt}` in one line works as well as one parameter on each line. The words are those of [Tools and their parameters](tools.md). For a tool of an extension nothing is offered under `params:`.

In a `.json` document, what you take gets quotes around a name or a text, and none around a number, `true` or `false`. A quote that you have typed already isn't doubled.

In YAML, a new line after a key without a value, such as `params:`, begins two columns further in.

A mistake is said under its line, in the words of `cof check`, with a fix where there is a clear one.

## Running a document

Press **▶ Run**. The Studio saves the document and every open file that it uses, runs it, and shows each step while it works, what every step wrote, and what the run used. **■ Stop** ends a run, and the earlier ones stay in the list on the **Runs** screen. A run goes on when you close the window; if you quit the Studio, it asks what to do with it.

A run reads the files on the disk, so what you have typed is saved first: in the document, in the files that its prompts are in, and in the documents that it uses. Other open files stay as they are. You can still undo what you typed.

- **Another program has changed one of these files meanwhile.** Nothing runs. The Studio shows the file, and you choose between the two texts.
- **Only the run knows which files it reads**, for example because a path has a tag in it, or because a tool can read files. If an open file isn't saved then, the window before the run names it.

The same is so for **▶ Run Again**, and before you try a step or go on from one.

Before a document runs, the Studio asks what there is to ask:

- **It needs more than a model**, for example to start programs or to reach other computers. The Studio lists what it needs, and which step needs it. Nothing runs until you press **Allow and Run**. Your yes holds for this document until it needs something else.
- **It has inputs.** There is a field for each, with what you gave the last time. Enter goes to the next field, and at last to the button. Shift+Enter begins a new line, and in a field with several lines Enter does so too. `⌘↵` (on Windows and Linux `Ctrl+Enter`) runs it from anywhere in the window.
- **It runs with `cof`.** Nothing is wrong with it: [it has something that `electricity` doesn't have yet](#a-document-that-runs-with-cof).

If the document has an error, this window says which, and **Show It in Write** goes there. You can run the document all the same. When there is nothing to ask, no window opens, also if there is an error. A run that is refused before its first step says why on the Flow, and under its line on the **Runs** screen.

It runs with the config and the keys that you use in a terminal. If you have no config yet, [Configuration](guidebook/11-configuration.md) says what goes in there.

The Flow also shows the steps of the documents that this one uses, each with its state, as they were when the run began. If you change, move or delete such a document later, the run keeps the steps that it had. Of a run that you started in `osi` or in a terminal nobody has kept them: then the Flow names the documents that have changed since, are gone, or can't be found from where the Studio looks, and leaves their steps out.

### A document that runs with `cof`

`electricity` doesn't have every tool of Circuitry yet. For a document with such a tool, the window before a run says:

> **This one runs with cof.** electricity doesn't have these tools yet: `pdf_extract`, `python_eval`.

There is nothing to change in the document. Press **Run with cof**. **Which steps use them** unfolds a list with the steps of each tool, also those that only let a model use it (`allow_tools`). If there are more than three tools, the sentence names the first three, and the list has all.

The tool can also be in a document that this one uses. The list then has the name of that document before its steps: "`parts/read.yml`: extracted". That counts even if the run would never come to it, for example in a branch that isn't taken: `electricity` doesn't start such a run. Two things it finds out only at the step itself, and the window can't tell you: a tool in the text of an `inline:`, and a used document that asks a model through an adapter that `electricity` doesn't have. Run such a document with `cof` in a terminal.

Any other reason has a short sentence of its own, for example "Its `runtime.persistence` works only in cof". If only your config has that setting, the sentence says "The config's `runtime.persistence`", and of an adapter that comes with the model of the run "The run's adapter `litellm`". If the reason is the adapter of the model, and the document doesn't name it itself, you can choose [another model](#the-model-of-a-run) in the same window, and `electricity` runs the document. The Studio says the same before it tries a step or goes on from one, and in Write there is a sentence under the line with the tool.

If `cof` isn't installed, or is too old, the window says that first, with the command that installs the newest one. `cof` needs Python 3.10 or newer.

On macOS and Linux:

```sh
curl -fsSL https://circuitry.studio/install.sh | sh
```

On Windows:

```powershell
py -m pip install -U https://github.com/KenanKStipek/circuitry/archive/refs/heads/main.zip
```

Then open the window again. If it still doesn't name the new `cof`:

- **It says that `cof` isn't installed.** Quit the Studio and start it again: it looks in the folders that your `PATH` had at its start. On Windows, pip warns when it puts `cof` into a folder that isn't in `Path`. Add the folder that the warning names to your `Path` first.
- **It goes on naming an old `cof`.** That one comes first in your `PATH`. The window says where it is: remove it.
- **It says that `cof` doesn't say its version.** Something is wrong with that one. `cof --version` in a terminal shows what.

To try a step or to go on from one, `cof` has to be 0.4.0 or newer.

### The model of a run

The window before a run says which model it will have, and where that comes from: `qwen3:8b Ollama, from your settings`. If there is nothing to ask, **▶ Run** starts at once; the arrow beside it, **Run With…** (`⇧⌘↵`, on Windows and Linux `Ctrl+Shift+Enter`), opens the window anyway. When the pointer rests on **▶ Run**, its hint has the model too.

**Change…** opens the list of models. Type a part of a model's name, or the beginning of its adapter's, choose with the arrow keys, and press Enter. The list has:

- the models of Ollama on this computer, and those that your settings name,
- what `pi` and Claude Code have, if they are installed. The Studio asks them once at its start, which takes some seconds, and again with **Look Again**,
- the name that you typed, with each adapter that you could use it with.

For a model of `pi` that can think, choose how much under **Thinking**, or leave it as in pi's settings: the window then says `thinking not set`. The highest level can take more than ten minutes for one reply.

The Studio remembers your choice for this document. It counts for the next runs, and for one that goes on from a step. **As in the Settings** takes it back. A step that names a model of its own keeps it; the window says how many do.

Without a choice, the first of these that names a model counts:

1. the document,
2. `CIRCUITRY_MODEL` and `CIRCUITRY_ADAPTER` in your environment,
3. the `circuitry.config.json` of the open folder, once you trust it,
4. the Studio's own default: in the settings, under **Model**. It is only for runs that the Studio starts,
5. your config for all of Circuitry.

A model and its adapter belong together. If the document, your environment or the folder names only one of the two, the Studio's own default isn't used either.

If a document has run only with models on this computer, and the next run would send its prompts somewhere else, the window says so once, with where they go. It opens for that also when there is nothing else to ask.

The **Runs** screen and the first line of the window say which model a run had, or how many different ones.

### When a model says nothing for a while

Some models think for minutes without a sign. After 30 seconds the step says so in the drawing, `nothing for 2m`, and it goes with the next word. The step's own panel counts the seconds, and says:

- what it can mean: `pi` and Claude Code print nothing while a model thinks without showing it, and a model on this computer may still have to be loaded,
- when the call ends by itself, for example after 5 minutes without any sign of life from the server, or 60 seconds after its start because of the prompt's `timeout_ms`,
- for `pi`, how to choose a lower thinking level, which answers sooner.

A server can show signs of life while its model says nothing, so a silence can last longer than that.

It isn't an error, and there is nothing to do. If you don't want to wait, press **■ Stop**. When a reply comes in one piece (`runtime.adapters.<name>.stream: false`, or an adapter that doesn't stream), the panel says only when the call ends.

## When a run asks you

A document can ask you something in the middle of a run, with an [`ask`](plugins/ask.md) step: whether to publish, what to change, which files to take. The run waits for your answer, and the Studio shows the question as a form.

- **On the Flow,** the form takes the place of the step's details, and the step says **waits for you**. A question that comes up while you look at the run is selected at once, unless you are typing somewhere else.
- **On the Runs screen,** **Waiting for You** is on top, with every question on this computer, the oldest first. A run that you started in a terminal is there too.
- **On every other screen,** the first line of the window says what waits and for how long. `a` leads there from anywhere, and from one question to the next, also after `esc`. While you type in a field, it is a letter.
- **While the window is in the background,** the app's icon asks for your attention once for each question. On macOS it has the number of questions, on Windows a dot, and on Linux the number where the desktop can show it.

In the form, `1` to `9` choose, and Tab goes to the next field. A field with more than eight options has a line to search in. `⌘↵` (on Windows and Linux `Ctrl+Enter`) sends the answer, or goes to the next page of a form that has several. If something is missing or doesn't fit, the form says so at the field, and nothing is sent.

- **`esc` is Later.** The question stays, with what you have written so far, also when you close the window or quit the Studio.
- **A countdown** stands still while you write, and goes on with Later. The form says how much time is left, and whether the defaults count then or the step fails because they aren't a whole answer.
- **The first answer counts.** If somebody was quicker in a terminal, or the run has ended, the form says so and keeps what you wrote until you close it.
- **A question that a model wrote** says so, with the document that it is in.

It is the same for a question in a document that this one uses.

After the answer, the step shows it, with where it was given and how long the run waited. The time that a run waited isn't counted as work: the last line has **Worked** and **Waited**, and the timeline shows a wait as a hatched bar.

**In Write,** the pane **Step** shows the form of the `ask` step under the cursor, as the run will show it, and its mistakes. You can try its fields; nothing is sent. Where it has a template, only the run knows what that gives.

### After a restart

If the computer restarts while a run waits for you, or the run's engine is gone for another reason, nothing is lost. The run is **Paused**: it isn't running, and it stays in the list with its question under **Waiting for You**.

- **Your answer starts it again.** The form says so before you type. The Studio shows the new run on the Flow, and what was done isn't done again. Nothing starts by itself, whatever you open or look at. Where something around the question begins again, such as a loop without a name, you are asked again, and [your answer isn't used](plugins/ask.md#after-a-restart).
- **The earlier run** then says which one it went on in, and the new one says which run it goes on with.
- **If it can't go on,** the Studio says why instead of showing the form, for example because its document has changed since, or because a key that it needs isn't set any more.
- **If the run was in a document that it uses, and that one has changed,** the form says so. That document begins again, and asks its questions again.
- **If it doesn't start,** for example because its model can't be reached, your answer is kept. The run is still under **Waiting for You**, and `g`, or **▶ Go On** on the Flow, tries again without asking you again.
- **`x`, Forget This Run…,** removes the run with its question. What it would have tidied up at its end isn't done then.

It is the same for a run that you started in `osi` or in a terminal, and a run of the Studio can go on there too. [How it works](plugins/ask.md#after-a-restart) has the details.

## Trying one step, and going on from it

A step that didn't do what you want can be tried again without the rest of the document. Both keys below act on the step that is selected, and `⌘` is `Ctrl` on Windows and Linux.

**`r`, Try Step**, on the Flow, in the Store, or in the Write screen for a step that has run. On the left is the step's prompt, which you can change, and what the step read in the run. On the right are the replies side by side, the run's own first, each with its time, tokens and cost, and with what the question right after it answers.

- `⌘↵` tries the step with the prompt as it is now, and with the model of the selected reply. For the run's own reply that is the model that it had, also when you have chosen another one for the document since. `m` opens the same list of models as before a run. Up to four tries go at once.
- `⌘S`, **Keep This Prompt**, puts your prompt into the document, or into the file that has it. Nothing else in that file changes. It is one step to undo in the Write screen, and it isn't saved until you save it or run the document. The prompt of a library document can't be kept.
- `g`, **Go On with This Reply**, starts a new run that has this reply in place of the old one.
- `s` stops a try, and `x` closes it, which deletes it. The others stay with the run until you close them.

**`g`, Go On from Here**, on the Flow, starts a new run at the selected step: it runs again, or it gets a value that you write. What came before it is reused and isn't paid again. The earlier run stays as it is. The new one says which run it comes from, and its timeline shows both from the point where they part.

Both also work for a step in a document that this one uses, as long as the run's state has that step. A `use` step with `outputs` keeps only those when it ends; then the Studio says at which step you can start instead. The prompt of such a step is changed in its own document.

If there is something to know before either starts, the Studio says so and waits for a yes: something that the earlier run has cleaned up since, a file that can be written over, or a change of the document since that run. Before a try, it also names each command and other tool that would run again. Before a new run it doesn't: everything after the step runs again there, as in any run of the document, also a tool that sends something.

## `electricity` in a terminal

It is the same command that you can [install by itself](../electricity/README.md), and it needs nothing of the Studio:

```sh
electricity --version
electricity run hello.yml -e name=World
```

If your shell doesn't look in `~/.local/bin`, the Studio says so once, with the line that you can add to your shell's file. For zsh, the shell of macOS, that is this line in `~/.zshrc`:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

The Studio never edits that file itself.

## Where things are

`~` is your home folder, on Windows `%USERPROFILE%`.

| What | Where |
| --- | --- |
| your documents | in your own folders, and nowhere else |
| Circuitry's config, which `cof` and `electricity` use too | `~/.config/circuitry/config.json` |
| the Studio's settings, with its own default for the model | `~/.config/circuitry/studio.json` |
| your own themes, which `osi` reads too | `~/.config/circuitry/themes` |
| the latest 200 runs, the inputs and the model that you last gave each document, the answers that you have begun and not sent, and what the Studio knows about the `electricity` that it installed | `~/.local/state/circuitry/studio` |
| the window's size and place, and what the system keeps for the window | on macOS `~/Library/Application Support`, `~/Library/Caches` and `~/Library/WebKit`; on Windows `%APPDATA%` and `%LOCALAPPDATA%`; on Linux `~/.config`, `~/.local/share` and `~/.cache`; each in `io.github.kenankstipek.circuitry-studio` |

`XDG_STATE_HOME` moves the runs, as it does for `osi`.

## Removing it

Your documents, runs, themes and settings stay, whichever way you remove it.

- **macOS:** Move **Circuitry Studio** from **Applications** to the Trash. To remove its `electricity` too, delete `~/.local/bin/electricity`.
- **Windows:** **Settings > Apps > Installed apps > Circuitry Studio > Uninstall**. It takes away the `electricity` that the Studio brought, and exactly the entry in your `Path` that it added. One that you installed yourself stays. If a document is still running, the uninstaller says that a part of `electricity` is left, and Windows removes it when you sign in next.
- **Debian, Ubuntu:** `sudo apt remove circuitry-studio`. **Fedora:** `sudo dnf remove circuitry-studio`. **openSUSE:** `sudo zypper remove circuitry-studio`. The `electricity` in `/usr/bin` goes with it.
- **AppImage:** Delete the file, and `~/.local/bin/electricity`.

To remove the rest as well, delete `studio.json`, the folder `studio`, and the folders `io.github.kenankstipek.circuitry-studio` that are listed under [Where things are](#where-things-are).
