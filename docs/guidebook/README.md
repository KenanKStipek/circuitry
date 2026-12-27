# The Circuitry Guidebook

Circuitry runs documents that call language models and tools. This book teaches you to write them, to understand what they did, and to trust them with real work. It starts with a first run and assumes nothing but that you have used a language model and can read a configuration file. Each chapter builds on the ones before it, and one example grows through the book: an agent that takes a bug report and works its way to a pull request.

The book is also a [PDF](circuitry-guidebook.pdf) and an [EPUB](circuitry-guidebook.epub).

[Dedication, acknowledgements, and about this book](front.md): who it is for, and how to read the examples.

## Start

1. [First run](01-first-run.md): install Circuitry, run a document of your own, and see what it wrote down.

## Part I. The machine

2. [Prompt](02-prompt.md): one call to a model, and an answer with a type and a place.
3. [Dynamic](03-dynamic.md): steps one after the other, or side by side.
4. [State](04-state.md): where every step leaves its result, and how to read it.
5. [Tools](05-tools.md): files, programs, the internet, and other agents.
6. [Errors](06-errors.md): retries, fallbacks, time limits, and cleaning up.

## Part II. The machine steering itself

[What Circuitry borrows from Gordon Pask](part-2.md) opens this part.

7. [If](07-if.md): take one path or another, decided by a rule or by a model.
8. [Loop](08-loop.md): do something for each item, or again until it is good enough.
9. [Reflector](09-reflector.md): let the model write the next steps, within limits.

## Part III. Documents and models

10. [Composition](10-composition.md): documents that use other documents, and the library.
11. [Configuration](11-configuration.md): which model runs, where, and with which limits.
12. [Trust](12-trust.md): what a document may do on your computer, and how it uses secrets.
13. [Complexity](13-complexity.md): measure how hard a prompt is, and choose the model by it.
14. [Decomposition](14-decomposition.md): split a prompt that is too hard or too long.

## Part IV. Running it

15. [Running](15-running.md): runs from a script, the terminal UI, and documents that a model writes.
16. [Watching a run](16-watching.md): messages from the document, `osi` and the Studio, what it cost, and a record of all runs.
17. [Resuming a run](17-resuming.md): go on where a run stopped, and keep every run.
18. [Testing](18-testing.md): runs without a model, steps that check themselves, and how to find out whether a prompt is good.
19. [Embedding](19-embedding.md): run documents from your own program, from a chat with Claude, or without Python.
20. [Issue to pull request](20-issue-to-pull-request.md): the whole agent, made so that it can be left alone.

## Appendices

- [Grammar](grammar.md): every form a document can take.
- [Commands and options](options.md): everything `cof` understands.
- [Catalog](catalog.md): every tool, adapter and runtime plugin.
- [Glossary](glossary.md): the words this book uses.

The [Orchestration Reference](../orchestration-reference.md) has every field of every step. [Building the book](build.md) says how the PDF and the EPUB are made.
