import { createSignal, For, onSettled, Show } from "solid-js";
import type { Example } from "../core/core";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";

const EMPTY: Example = { name: "", category: "", about: "One prompt, to begin with." };

/** Makes a document in the folder: an empty one, or a copy of one of the library's examples. */
export function NewDocument() {
  const studio = useStudio();
  return (
    <Dialog
      open={studio.newDocumentOpen()}
      onClose={() => studio.setNewDocumentOpen(false)}
      title="New Document"
      class="new-document"
    >
      <NewDocumentForm />
    </Dialog>
  );
}

function NewDocumentForm() {
  const studio = useStudio();
  const [examples, setExamples] = createSignal<Example[]>([EMPTY]);
  const [chosen, setChosen] = createSignal("");
  const [name, setName] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  onSettled(() => {
    studio.documentExamples().then(
      (all) => setExamples([EMPTY, ...all]),
      (problem: unknown) => setError(String(problem)),
    );
  });
  const create = async () => {
    // What the field has, also when it was only just typed.
    const path = name().trim();
    if (path === "") return void setError("Give it a name first.");
    try {
      await studio.writing.create(path, chosen() || null);
      studio.setNewDocumentOpen(false);
    } catch (problem) {
      setError(String(problem instanceof Error ? problem.message : problem));
    }
  };
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        void create();
      }}
    >
      <label class="sub" for="new-document-name">
        Name
      </label>
      <input
        id="new-document-name"
        class="palette-input"
        placeholder="triage.yml"
        autocomplete="off"
        spellcheck="false"
        value={name()}
        aria-describedby={error() ? "new-document-error" : undefined}
        onInput={(event) => {
          setName(event.currentTarget.value);
          setError(null);
        }}
      />
      <Show when={error()}>
        <p id="new-document-error" class="form-error" role="alert">
          {error()}
        </p>
      </Show>
      <fieldset>
        <legend class="sub">Begin With</legend>
        <div class="examples">
          <For each={examples()}>
            {(example) => (
              <label class="example">
                <input
                  type="radio"
                  name="example"
                  value={example.name}
                  checked={chosen() === example.name}
                  onChange={() => setChosen(example.name)}
                />
                <b>{example.name ? example.name.split("/").at(-1) : "An empty document"}</b>
                <span class="tree-aside">{example.category}</span>
                <small>{example.about}</small>
              </label>
            )}
          </For>
        </div>
      </fieldset>
      <div class="pane-actions">
        <Button class="btn btn-primary" type="submit">
          Create
        </Button>
        <Button class="btn btn-ghost" onClick={() => studio.setNewDocumentOpen(false)}>
          Cancel
        </Button>
      </div>
    </form>
  );
}
