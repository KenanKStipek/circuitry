import { createSignal, For, onSettled, Show, untrack } from "solid-js";
import type { Engines, GoOnWith, StartNote } from "../core/core";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { visible } from "../kit/quoted";
import { wordsOf } from "../kit/words-of";
import { Leaves, ModelLine } from "../models/ModelLine";
import { ModelList } from "../models/ModelList";
import { NotSaved, WhatItNeeds } from "../runs/RunDialog";
import { canRun, RunsWithCof } from "../runs/RunsWithCof";
import { useStudio } from "../studio";
import type { StartAsked } from "./trying";

/** What is asked for a try, for a run that goes on, and for a prompt that is kept. */
export function TryDialogs() {
  const studio = useStudio();
  const { trying } = studio;
  const title = () => (trying.asked()?.what === "try" ? "Try One Step" : "Go On from Here");
  return (
    <>
      <Dialog
        open={trying.asked() !== null}
        onClose={() => trying.dontStart()}
        title={title()}
        class="run-dialog"
        initialFocus={firstButton}
      >
        {/* Not keyed: what is typed stays while there is more to say. */}
        <Show when={trying.asked()}>{(asked) => <StartForm asked={asked()} />}</Show>
      </Dialog>
      <Dialog open={trying.modelsOpen()} onClose={() => trying.closeModels()} title="Add a Model" class="models-dialog">
        <Show when={trying.modelsOpen() && trying.step()?.run}>
          {(run) => (
            <ModelList
              load={() => studio.modelsFor({ run: run() })}
              current={null}
              onChoose={(model) => void (model && trying.try(model))}
            />
          )}
        </Show>
      </Dialog>
      <Dialog open={trying.keepAsked() !== null} onClose={() => trying.dontKeep()} title="Keep This Prompt?" class="leave">
        <For each={trying.keepAsked()?.notes}>{(note) => <p>▲ {visible(note)}.</p>}</For>
        <div class="pane-actions">
          <Button class="btn btn-primary" autofocus data-press="off" onClick={() => trying.keepNow(trying.keepAsked()!.files)}>
            Keep It
          </Button>
          <Button class="btn btn-ghost" onClick={() => trying.dontKeep()}>
            Cancel
          </Button>
        </div>
      </Dialog>
    </>
  );
}

const firstButton = () => document.querySelector<HTMLElement>(".run-dialog :is(.start-choice button, button[type=submit])");

function Notes(props: { notes: StartNote[] }) {
  return (
    <Show when={props.notes.length > 0}>
      <section aria-label="Before it starts">
        <h3 class="sub">Before it starts</h3>
        <ul class="start-notes">
          <For each={props.notes}>{({ text }) => <li>▲ {visible(text)}.</li>}</For>
        </ul>
      </section>
    </Show>
  );
}

function StartForm(props: { asked: StartAsked }) {
  const studio = useStudio();
  const { trying } = studio;
  const before = () => props.asked.before;
  const isUnsupported = () => before().run.unsupported.length > 0;
  const isCofMissing = () => isUnsupported() && engines() !== null && !canRun(engines()!.cof, true);
  const canStart = () => before().cannot === null && !before().run.must_fetch && !isCofMissing();
  const [engines, setEngines] = createSignal<Engines | null>(null);
  const choice = () => (props.asked.what === "choose" ? props.asked : null);
  const [own, setOwn] = createSignal(false);
  const [error, setError] = createSignal<string | null>(() => props.asked.problem);
  let typed = untrack(() => choice()?.now ?? "");
  const choose = (isOwn: boolean) => {
    setOwn(isOwn);
    void trying.chooseValue(isOwn ? { value: typed } : "nothing");
  };
  let form!: HTMLFormElement;
  const field = () => form.querySelector<HTMLTextAreaElement>(".start-value");
  let isStarting = false;
  const start = async () => {
    // The native menu and the page can both hear the same key press.
    if (!canStart() || isStarting) return;
    const value: GoOnWith | undefined = choice() ? (own() ? { value: typed } : "nothing") : undefined;
    isStarting = true;
    try {
      await studio.startAskedOver(value);
    } catch (problem) {
      setError(wordsOf(problem));
    } finally {
      isStarting = false;
    }
  };
  onSettled(() => {
    if (isUnsupported()) studio.engines().then(setEngines, (problem: unknown) => setError(wordsOf(problem)));
  });
  const needsYes = () => before().asks.length > 0;
  const does = () => (props.asked.what === "try" ? "Try" : "Go On");
  return (
    <form
      ref={(element) => (form = element)}
      onSubmit={(event) => {
        event.preventDefault();
        void start();
      }}
      onKeyDown={(event) => {
        if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) return;
        event.preventDefault();
        void start();
      }}
    >
      <div class="run-head">
        <Show when={choice()}>
          {(choice) => (
            <p class="run-title">
              A new run from <b>{visible(choice().name)}</b>
            </p>
          )}
        </Show>
        <Show when={before().reused}>
          {(reused) => <p class="muted">Reused, and not paid again: {reused().line}. The earlier run stays as it is.</p>}
        </Show>
      </div>
      <div class="run-body" role="group" aria-label="Before it starts" tabindex="0">
        <Show when={before().cannot}>{(cannot) => <p class="form-error">{visible(cannot().text)}</p>}</Show>
        <Show when={isUnsupported()}>
          <RunsWithCof all={before().run.unsupported} cof={engines()?.cof} fromAStep />
        </Show>
        <Show when={choice()}>
          <div class="start-choice" role="group" aria-label="The step">
            <Button class="btn btn-outline" aria-pressed={own() ? "false" : "true"} onClick={() => choose(false)}>
              Run It Again
            </Button>
            <Button
              class="btn btn-outline"
              aria-pressed={own() ? "true" : "false"}
              onClick={() => {
                choose(true);
                requestAnimationFrame(() => field()?.focus());
              }}
            >
              Give It a Value
            </Button>
          </div>
          <Show when={own()}>
            <textarea
              class="palette-input start-value"
              aria-label="Its value"
              spellcheck="false"
              value={typed}
              onInput={(event) => (typed = event.currentTarget.value)}
            />
          </Show>
        </Show>
        <Show when={props.asked.what !== "try"} fallback={<Leaves model={before().run.model} />}>
          <ModelLine model={before().run.model} />
        </Show>
        <NotSaved all={props.asked.unsaved} />
        <Notes notes={before().notes} />
        <Show when={before().run.not_fetched.length > 0}>
          <h3 class="sub">Not fetched yet</h3>
          <ul class="run-needs">
            <For each={before().run.not_fetched}>{(why) => <li>{visible(why)}</li>}</For>
          </ul>
        </Show>
        <WhatItNeeds before={before().run} />
      </div>
      <Show when={error()}>
        <p class="form-error" role="alert">
          {error()}
        </p>
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-primary" type="submit" data-press="off" disabled={!canStart()}>
          {needsYes() ? `Allow and ${does()}` : does()}
        </Button>
        <Button class="btn btn-ghost" onClick={() => trying.dontStart()}>
          Cancel
        </Button>
      </div>
    </form>
  );
}
