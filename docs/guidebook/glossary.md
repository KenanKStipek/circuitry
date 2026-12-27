# Glossary

**Document.** A YAML file that says what a run does: a list of steps, and the limits they work in. The reference also calls it an *orchestration*.

**Effect.** What the reference and the program's messages call a step.

**Input.** A value that the run gets from outside, for instance with `-e name=World`. A document reads it as `{{input.name}}`.

**Model.** What answers a prompt: a language model on your computer or at a provider.

**Prompt.** A step that sends text to a model and keeps the answer.

**Run.** One execution of a document, from the first step to the last.

**State.** The record of a run, and the place where its steps find each other's results: a tree with one entry for each step, under the step's name. The reference calls it the *shadow state*.

**Step.** One entry in a document's list of `effects`, with a type and a name.

**Token.** The unit that models read, write and charge for, a little less than a word.
