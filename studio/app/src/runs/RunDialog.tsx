import { createSignal, For, onSettled, Show } from "solid-js";
import type { Engines } from "../core/core";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { wordsOf } from "../kit/words-of";
import { useStudio } from "../studio";
import type { Asked } from "./watching";

/** What a document needs and takes, before it runs. */
export function RunDialog() {
  const { watching } = useStudio();
  return (
    <Dialog open={watching.asked() !== null} onClose={() => watching.dontRun()} title="Run" class="run-dialog">
      <Show when={watching.asked()} keyed>
        {(asked) => <RunForm asked={asked} />}
      </Show>
    </Dialog>
  );
}

const fieldId = (name: string) => `run-input-${name}`;

function RunForm(props: { asked: Asked }) {
  const studio = useStudio();
  const before = () => props.asked.before;
  const [engines, setEngines] = createSignal<Engines | null>(null);
  const [error, setError] = createSignal<string | null>(() => props.asked.problem);
  const asks = () => before().asks.length > 0;
  let form!: HTMLFormElement;
  const isUnsupported = () => before().unsupported.length > 0;
  const cof = () => engines()?.cof;
  const canRun = () => !before().must_fetch && (!isUnsupported() || cof()?.new_enough === true);
  /** What would run it, as the button says. */
  const engine = () => {
    const [name, its] = isUnsupported() ? (["cof", cof()] as const) : (["electricity", engines()?.electricity] as const);
    return its?.new_enough ? `${name} ${its.version}` : null;
  };

  onSettled(() => {
    form.querySelector<HTMLElement>("textarea, button[type=submit]")?.focus();
    studio.engines().then(setEngines, (problem: unknown) => setError(wordsOf(problem)));
  });

  /** A text is shown as it is, and anything else as JSON. */
  const defaultOf = (json: string | null) => {
    if (json === null) return "";
    const value: unknown = JSON.parse(json);
    return typeof value === "string" ? value : json;
  };
  const run = async () => {
    // What the fields have, also when it was only just typed. One that is left empty has its default.
    const texts = new Map(
      before().inputs.map(({ name }) => [name, form.querySelector<HTMLTextAreaElement>(`#${CSS.escape(fieldId(name))}`)!.value]),
    );
    const missing = before().inputs.find(({ name, required, default: known }) => required && known === null && !texts.get(name));
    if (missing) {
      setError(`${missing.name} is needed.`);
      form.querySelector<HTMLElement>(`#${CSS.escape(fieldId(missing.name))}`)?.focus();
      return;
    }
    const inputs = before().inputs.flatMap(({ name, required }) => {
      const value = texts.get(name)!;
      return value === "" && !required ? [] : [{ name, value }];
    });
    try {
      await studio.startAsked(inputs, isUnsupported() ? "cof" : null);
    } catch (problem) {
      setError(wordsOf(problem));
    }
  };
  return (
    <form
      ref={(element) => (form = element)}
      onSubmit={(event) => {
        event.preventDefault();
        void run();
      }}
    >
      <p class="run-title">
        <b>{props.asked.document}</b>
        <Show when={engine()}>{(engine) => <span class="muted"> with {engine()}</span>}</Show>
      </p>
      <Show when={isUnsupported()}>
        <section aria-label="What electricity can’t run yet">
          <h3 class="sub">electricity can’t run it yet</h3>
          <ul class="run-needs">
            <For each={before().unsupported}>{(why) => <li>{why}</li>}</For>
          </ul>
          <Show when={engines() && !cof()?.new_enough}>
            <p class="muted">cof can. It isn’t installed here, or it is too old.</p>
          </Show>
        </section>
      </Show>
      <Show when={before().not_fetched.length > 0}>
        <section aria-label="What must be fetched">
          <h3 class="sub">Not fetched yet</h3>
          <ul class="run-needs">
            <For each={before().not_fetched}>{(why) => <li>{why}</li>}</For>
          </ul>
        </section>
      </Show>
      <Show when={asks() && !before().must_fetch}>
        <section aria-label="What it needs">
          <Show when={before().needs.length > 0}>
            <h3 class="sub">
              It uses:{" "}
              {before()
                .needs.map(({ word }) => word)
                .join(", ")}
            </h3>
          </Show>
          <dl class="run-needs">
            <For each={before().needs}>
              {(need) => (
                <div>
                  <dt>▲ {need.word}</dt>
                  <dd>
                    {need.about} <span class="muted">· {need.by.join(", ")}</span>
                  </dd>
                </div>
              )}
            </For>
          </dl>
          <Show when={before().not_found.length > 0}>
            <p>
              Not found from here: <b>{before().not_found.join(", ")}</b>. What that needs isn’t known before it runs.
            </p>
          </Show>
          <p class="muted">Allow it? The Studio asks again when the document needs something else.</p>
          <Show when={before().library.length > 0}>
            <p class="muted">
              From a library: <b>{before().library.join(", ")}</b>. That yes is recorded for each such document until it or
              something it uses changes, as <code>cof trust</code> does it, and holds for cof and electricity too.
            </p>
          </Show>
        </section>
      </Show>
      <Show when={before().inputs.length > 0}>
        <section class="run-inputs" aria-label="Inputs">
          <h3 class="sub">Inputs</h3>
          <For each={before().inputs}>
            {(input) => (
              <div class="run-input">
                <label for={fieldId(input.name)}>
                  {input.name}{" "}
                  <span class="muted">{[input.type, input.required ? null : "optional"].filter(Boolean).join(", ")}</span>
                </label>
                <textarea
                  id={fieldId(input.name)}
                  class="palette-input"
                  rows={(before().last[input.name] ?? defaultOf(input.default)).includes("\n") ? 6 : 1}
                  spellcheck="false"
                  placeholder={input.description ?? undefined}
                  aria-description={input.description ?? undefined}
                  value={before().last[input.name] ?? defaultOf(input.default)}
                  onInput={() => setError(null)}
                  onKeyDown={(event) => {
                    // Enter is a new line, and with the key for running it runs.
                    if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) return;
                    event.preventDefault();
                    void run();
                  }}
                />
              </div>
            )}
          </For>
        </section>
      </Show>
      <Show when={error()}>
        <p class="form-error" role="alert">
          {error()}
        </p>
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-primary" type="submit" data-press="off" disabled={!canRun()}>
          {isUnsupported() ? "Run with cof" : asks() && !before().must_fetch ? "Allow and Run" : "Run"}
        </Button>
        <Button class="btn btn-ghost" onClick={() => studio.watching.dontRun()}>
          Cancel
        </Button>
      </div>
    </form>
  );
}
