# Circuitry Studio

A desktop app for macOS, Linux and Windows where you write a Circuitry document, run it, see why it did what it did, and change it.

![The Flow of a run](design/flow.png)

The next release has the first packages of it, as a preview: [docs/studio.md](../docs/studio.md) says how to install it. So far there are its window, its themes, with your own ones, the Write screen, where a document is text and drawing at once, and the screens for runs: Runs, Flow and Store. It runs a document with the `electricity` that it brings, or with `cof` where electricity can't, and asks first when the document needs more than a model. It shows the question that a run asks you as a form, and sends your answer. If a restart has put the run aside meanwhile, the answer starts it again. One step of a run can be tried again with another prompt or model, and a new run can start from it. [app/README.md](app/README.md) says how to build and start it. [DESIGN.md](DESIGN.md) says what it will be, and [#1022](https://github.com/KenanKStipek/circuitry/issues/1022) where it stands.

The pictures are drawn by a page in [`design/source`](design/source/studio.html). Open it in a browser with `?s=run&play=4` to watch the run in them, and add `&theme=gruvbox-light` for another theme.
