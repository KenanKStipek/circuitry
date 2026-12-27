<!-- dedication -->

*For Rachel, Evan, and Wes*

<!-- acknowledgements -->

# Acknowledgements

Thank you to Gordon Pask (1928–1996), whose writing on conversation theory inspired what became Circuitry.

Pask held that understanding is not handed from one party to another. It is worked out between them: one explains, the other explains it back in their own words, and they go on correcting each other until they agree, or know exactly where they don't. The parties could be people, machines, or one person alone.

Circuitry does not implement his theory. But its effects answer each other through a shared state, a loop looks at its own work and goes round again, and a reflector lays its own plans. That is where the idea came from.

<!-- preface -->

# About this book

Circuitry runs documents that call language models and tools. You write down the steps and the limits. The models steer: they pick the path, decide when the work is good enough, and write next steps of their own. This book teaches you to write such documents, to understand what they did, and to trust them with real work.

**Who it is for.** You have used a language model, and you can read a short program or a configuration file. You don't need to know Python, and you don't need to have built an agent before.

**How it goes.** The first chapter gets a document running. Part I explains the machine: prompts, order, state, tools, errors. Part II gives the model the wheel. Part III is about documents that use other documents, about models, and about what a document may do on your computer. Part IV runs it all for real: watching, stopping, resuming, testing. One example grows through the whole book: an agent that takes a bug report and works its way to a pull request.

**How to read the examples.** Every document in this book is checked by Circuitry's own tests. An example marked **✗** is wrong on purpose, and `cof check` refuses it. One marked **⚠** gets a warning. A few mistakes only show while a document runs; those are marked **✗ at run time**, and the text says what happens. What a model answers in an example is what one really answered. Yours will answer in other words.

**Which version.** The page behind the title says which version this book describes. Circuitry is young, and a new version may change things; its changelog says what.

<!-- shape -->

![The shape of the language. What this book calls a document and a step is an orchestration and an effect here, and the two effects with the thicker line are the base of the rest. The lines at the sides lead back up, to effects inside effects and documents inside documents.](../assets/guidebook/shape-of-the-language.svg)
