# Glossary

**Adapter.** The part of Circuitry that talks to one source of models, such as `ollama` or `openai`.

**Alias.** A second name for an adapter, with an address, a key or limits of its own.

**Attempt.** One try at a step. With `retries` or `provider_fallbacks` a step can have several.

**Band.** A range of scores, and the model that gets the prompts in it.

**Capability.** What the program's messages call one of the seven kinds of things that a document can ask for: `shell`, `python_eval`, `fs-write`, `fs-read`, `network`, `env`, `ask`.

**CEL.** The language of conditions in a document, such as `state.prime.facts.value.kind == 'bug'`. It reads the state, and answers yes or no, or computes a value.

**Chain.** A group whose steps run one after the other. Each can read what the ones before it left.

**Configuration.** The files that say who does the work: which models and tools there are, where, and with which limits.

**Condition.** The question that an `if` or a `while` asks: a rule in CEL, a question to a model, or one to a decision model.

**Container.** A small system of its own on your computer, with its own files, in which a program sees only what you put there.

**Decision model.** A model that answers a question with a number: how likely it is that the answer is yes.

**Decomposition.** Having a model take a large task apart into several steps, before the prompt is sent.

**Document.** A YAML file that says what a run does: a list of steps, and the limits they work in. The reference also calls it an *orchestration*.

**Dry run.** Going through a document without asking a model or starting a tool, to see the prompts that it would send.

**Effect.** What the reference and the program's messages call a step.

**Event.** One thing that happened in a run, such as the start or the end of a step. `--events` writes each as a line of JSON.

**Exit code.** The number with which a program ends. 0 means that all went well.

**Expectation.** A rule under `expect` that the result of a step must fulfill. If it doesn't, the step has failed.

**Fallback.** Another model or provider that is asked when the first one fails, or answers in the wrong form.

**Fork.** A copy of a repository on GitHub that belongs to another account. It can suggest changes, and has no rights in the original.

**Group.** A `dynamic`: a step that holds other steps, and says how they run.

**Hook.** A program that Git starts by itself, for instance before each commit.

**Input.** A value that the run gets from outside, for instance with `-e name=World`. A document reads it as `{{input.name}}`.

**Interface.** The part at the top of a document that says which inputs it takes and which outputs it gives back, each with a name and a type.

**Label.** A name for a run, a step or a pass that is shown to people. It changes nothing.

**Library.** Documents that can be called by name: the one that comes with Circuitry, a folder of your own, or a folder in a repository on GitHub.

**Live state.** The state of a run that is still going on, which `--live-state` writes into a file.

**Loop.** A step that runs the steps in its body more than once: for each entry of a list, or as long as a condition is a yes.

**MCP.** The Model Context Protocol, a common way for services to offer tools to programs that work with models.

**Model.** What answers a prompt: a language model on your computer or at a provider.

**Output.** A value that a document gives back to whoever ran it, under a name that its interface declares.

**Pass.** One time through the body of a loop. Each has its own place in the state, `iter_0`, `iter_1` and so on.

**Path.** Where a value is in the state: the names from the top down to it, such as `prime.facts.value.kind`.

**Persistence.** Keeping the state of every run in a database or a file, chosen in the configuration.

**Plan.** A list of steps that a model writes for a `reflector` while the document runs. It is checked and then run as a document of its own.

**Profile.** A file that says how to run a document: with which models, which inputs, and which steps switched off.

**Prompt.** A step that sends text to a model and keeps the answer.

**Prompt injection.** A text that a model was given to work on, and that it takes for an instruction.

**Reference.** `{from: <path>}` in a step's parameters. It hands over the value at that path as it is.

**Reflector.** A step that asks a model for a plan, checks it, and runs it.

**Report.** A step that says something to whoever is watching the run, and does nothing else.

**Resume.** Going on with a run that stopped. The steps that were done keep their results, and the others run.

**Routing.** Choosing the model for a prompt by its score.

**Run.** One execution of a document, from the first step to the last.

**Runtime plugin.** An addition to Circuitry that is switched on in the configuration, and notes or sends on what every run does. A document doesn't call it.

**Schema.** A description of the form that a value must have, in the language JSON Schema.

**Score.** A number from 0 to 100 that says how much there is in a prompt. Circuitry counts it before the prompt is sent, without a model.

**Secret.** A key or a password that a document uses by a name. Where it is, your configuration says.

**Section.** A piece of a template between `{{#path}}` and `{{/path}}`. It repeats for each entry of a list, and is left out if there is nothing at the path.

**Splitting.** Cutting a long input into parts, asking the same question about each, and putting the answers together.

**State.** The record of a run, and the place where its steps find each other's results: a tree with one entry for each step, under the step's name. The reference calls it the *shadow state*.

**Step.** One entry in a document's list of `effects`, with a type and a name.

**Template.** Text with places in double braces, which are filled in from the state when the step runs.

**Token.** The unit that models read, write and charge for, a little less than a word.

**Tool.** What a `tool` step uses to do something that a model can't: read a file, run a program, send a request.

**Tree.** A group whose steps all start together. None can read what another one leaves.

**Webhook.** A message that a service such as GitHub sends to a server of yours as soon as something happens.

**Worktree.** A second copy of a Git repository's files, made by Git beside the first.
