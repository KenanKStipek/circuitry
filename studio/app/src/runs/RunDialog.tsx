import { createSignal, For, onSettled, Show } from "solid-js";
import type { BeforeRun, Engines, NamedModel, Setting } from "../core/core";
import { several } from "../drawing/words";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { Quoted, visible } from "../kit/quoted";
import { wordsOf } from "../kit/words-of";
import { ModelLine } from "../models/ModelLine";
import { ModelList } from "../models/ModelList";
import { useStudio } from "../studio";
import type { Asked } from "./watching";

/** What a document needs and takes, before it runs. */
export function RunDialog() {
  const { watching } = useStudio();
  return (
    <Dialog
      open={watching.asked() !== null}
      onClose={() => watching.dontRun()}
      title="Run"
      class="run-dialog"
      initialFocus={firstField}
    >
      <Show when={watching.asked()} keyed>
        {(asked) => <RunForm asked={asked} />}
      </Show>
    </Dialog>
  );
}

/** Whoever wanted to see it before the run comes for the model. */
const firstField = () =>
  document.querySelector<HTMLElement>(
    ".run-dialog .wanted .model-change, .run-dialog form:not(.wanted) :is(textarea, button[type=submit])",
  );

/** Documents that need something, each with where it is: a document can call its own libraries anything. */
function FromLibrary(props: { all: { name: string; place: string }[] }) {
  return (
    <For each={props.all}>
      {({ name, place }, index) => (
        <>
          <Show when={index() > 0}>, </Show>
          <b>
            <Quoted text={name} />
          </b>{" "}
          (<Quoted text={place} most={160} />)
        </>
      )}
    </For>
  );
}

/** Which program runs is said by itself: it is what matters most. */
function whatItSets(settings: Setting[]) {
  const others = settings.filter(({ runs }) => !runs).length;
  if (others === settings.length) return `It sets: ${several(others, "setting")} of its own run`;
  return `It sets which program runs${others === 0 ? "" : `, and ${several(others, "other setting")} of its own run`}`;
}

/** The names of documents, in a sentence. */
function Names(props: { all: string[] }) {
  return (
    <For each={props.all}>
      {(name, index) => (
        <>
          <Show when={index() > 0}>, </Show>
          <b>
            <Quoted text={name} />
          </b>
        </>
      )}
    </For>
  );
}

/** What a document does besides calling a model, which one says yes to. */
export function WhatItNeeds(props: { before: BeforeRun }) {
  const before = () => props.before;
  const asks = () => before().asks.length > 0;
  return (
    <>
      <Show when={asks() && !before().must_fetch}>
        <section aria-label="What it needs">
          <dl class="run-needs">
            <For each={before().needs}>
              {(need) => (
                <div>
                  <dt>▲ {need.word}</dt>
                  <dd>
                    {need.about}
                    <span class="muted">
                      {" · "}
                      <For each={need.by}>
                        {(by, index) => (
                          <>
                            <Show when={index() > 0}>, </Show>
                            <Quoted text={by} most={120} />
                          </>
                        )}
                      </For>
                    </span>
                  </dd>
                </div>
              )}
            </For>
          </dl>
          <Show when={before().settings.length > 0}>
            <p>
              It sets what <code>cof trust</code> would mark in a project’s config:
            </p>
            {/* Never shortened: this is what one says yes to. */}
            <dl class="run-settings">
              <For each={before().settings}>
                {(setting) => (
                  <div>
                    <dt>
                      ▲ <bdi>{visible(setting.path)}</bdi> = <bdi>{visible(setting.value)}</bdi>
                    </dt>
                    <dd class="muted">{setting.about}</dd>
                  </div>
                )}
              </For>
            </dl>
          </Show>
          <Show when={before().not_found.length > 0}>
            <p>
              Not found from here: <Names all={before().not_found} />. What that needs isn’t known before it runs.
            </p>
          </Show>
          <Show when={before().not_read.length > 0}>
            <p>
              Can’t be read here: <Names all={before().not_read} />. What it needs isn’t known.
            </p>
          </Show>
          <p class="muted">Allow it? The Studio asks again when the document needs something else.</p>
          <Show when={before().library.length > 0}>
            <p class="muted">
              From a library: <FromLibrary all={before().library} />. That yes is recorded for each such document until it or
              something it uses changes, as <code>cof trust</code> does it, and holds for cof and electricity too.
            </p>
          </Show>
        </section>
      </Show>
      <Show when={before().allowed.length > 0}>
        <p class="muted">
          Already allowed: <FromLibrary all={before().allowed} />.
        </p>
      </Show>
    </>
  );
}

const fieldId = (name: string) => `run-input-${name}`;

function RunForm(props: { asked: Asked }) {
  const studio = useStudio();
  const before = () => props.asked.before;
  const [engines, setEngines] = createSignal<Engines | null>(null);
  const [error, setError] = createSignal<string | null>(() => props.asked.problem);
  const asks = () => before().asks.length > 0;
  const unknown = () => before().not_found.length + before().not_read.length;
  const [model, setModel] = createSignal(() => before().model);
  const [isChoosing, setIsChoosing] = createSignal(false);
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
    // What the document needs stays in sight, above the first field.
    firstField()?.focus({ preventScroll: true });
    studio.engines().then(setEngines, (problem: unknown) => setError(wordsOf(problem)));
  });

  /** A text is shown as it is, and anything else as JSON. */
  const defaultOf = (json: string | null) => {
    if (json === null) return "";
    const value: unknown = JSON.parse(json);
    return typeof value === "string" ? value : json;
  };
  const chosen = (): NamedModel | null => {
    const { from, provider, model: name } = model();
    return from === "choice" && provider !== null && name !== null ? { provider, model: name } : null;
  };
  const closeModels = () => {
    setIsChoosing(false);
    form.querySelector<HTMLElement>(".model-change")?.focus();
  };
  const choose = async (its: NamedModel | null) => {
    try {
      setModel(await studio.chooseModel(props.asked.document, its));
      setError(null);
      closeModels();
    } catch (problem) {
      setError(wordsOf(problem));
    }
  };
  const run = async () => {
    // What the fields have, also when it was only just typed. One that is left empty has its default.
    const texts = new Map(
      before().inputs.map(({ name }) => [name, form.querySelector<HTMLTextAreaElement>(`#${CSS.escape(fieldId(name))}`)!.value]),
    );
    const missing = before().inputs.find(({ name, required, default: known }) => required && known === null && !texts.get(name));
    if (missing) {
      setError(`${visible(missing.name)} is needed.`);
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
      class={{ wanted: props.asked.isWanted }}
      onKeyDown={(event) => {
        // Enter is a new line in a field, and with the key for running it runs. In the list of models it chooses one.
        const isRun = event.key === "Enter" && (event.metaKey || event.ctrlKey);
        if (!isRun || (event.target as Element).closest(".models")) return;
        event.preventDefault();
        if (canRun()) void run();
      }}
      onSubmit={(event) => {
        event.preventDefault();
        void run();
      }}
    >
      <div class="run-head">
        <p class="run-title">
          <b>
            <Quoted text={props.asked.document} />
          </b>
          <Show when={engine()}>
            {(engine) => (
              <span class="muted">
                {" "}
                with <Quoted text={engine()} />
              </span>
            )}
          </Show>
        </p>
        <Show when={asks() && !before().must_fetch}>
          <Show when={before().needs.length > 0}>
            <h3 class="sub">
              It uses:{" "}
              {before()
                .needs.map(({ word }) => word)
                .join(", ")}
            </h3>
          </Show>
          <Show when={before().settings.length > 0}>
            <h3 class="sub">{whatItSets(before().settings)}</h3>
          </Show>
          <Show when={unknown() > 0}>
            <h3 class="sub">Not known: the needs of {several(unknown(), "document")} that it uses</h3>
          </Show>
        </Show>
      </div>
      {/* A long list is read with the arrow keys too. */}
      <div class="run-body" role="group" aria-label="Before it runs" tabindex="0">
        <Show when={isUnsupported()}>
          <section aria-label="What electricity can’t run yet">
            <h3 class="sub">electricity can’t run it yet</h3>
            <ul class="run-needs">
              <For each={before().unsupported}>{(why) => <li>{visible(why)}</li>}</For>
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
              <For each={before().not_fetched}>{(why) => <li>{visible(why)}</li>}</For>
            </ul>
          </section>
        </Show>
        <ModelLine model={model()}>
          <Button
            class="btn btn-outline btn-sm model-change"
            aria-expanded={isChoosing() ? "true" : "false"}
            onClick={() => (isChoosing() ? closeModels() : setIsChoosing(true))}
          >
            {isChoosing() ? "Close the List" : "Change…"}
          </Button>
        </ModelLine>
        <Show when={isChoosing()}>
          <ModelList
            load={() => studio.modelsFor({ document: props.asked.document })}
            current={chosen()}
            otherwise="As in the Settings"
            onChoose={(its) => void choose(its)}
            onClose={closeModels}
          />
        </Show>
        <WhatItNeeds before={before()} />
        <Show when={before().inputs.length > 0}>
          <section class="run-inputs" aria-label="Inputs">
            <h3 class="sub">Inputs</h3>
            <For each={before().inputs}>
              {(input) => (
                <div class="run-input">
                  <label for={fieldId(input.name)}>
                    <Quoted text={input.name} />{" "}
                    <span class="muted">
                      {visible([input.type, input.required ? null : "optional"].filter(Boolean).join(", "))}
                    </span>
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
                  />
                </div>
              )}
            </For>
          </section>
        </Show>
      </div>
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
