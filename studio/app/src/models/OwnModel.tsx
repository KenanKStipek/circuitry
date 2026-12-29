import { createSignal, onSettled, Show } from "solid-js";
import type { ModelList as Models, NamedModel } from "../core/core";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { Quoted } from "../kit/quoted";
import { useStudio } from "../studio";
import { ModelList } from "./ModelList";
import { modelInShort, splitLevel } from "./words";

const OTHERWISE = "As in Circuitry’s Settings";

/** The Studio's own default for its runs. */
export function OwnModel() {
  const studio = useStudio();
  const [list, setList] = createSignal<Models | null>(null);
  const [isChoosing, setIsChoosing] = createSignal(false);
  let button!: HTMLButtonElement;
  const own = () => studio.settings().model;
  const load = async () => {
    const found = await studio.modelsFor(null);
    setList(found);
    return found;
  };
  // Without an answer it says no more than that it is as there.
  onSettled(() => void load().catch(() => {}));
  const close = () => {
    setIsChoosing(false);
    button.focus();
  };
  const choose = (model: NamedModel | null) => {
    studio.setOwnModel(model);
    close();
  };
  const name = (model: NamedModel) => {
    const { name, level } = splitLevel(model);
    return level ? `${name} · ${level}` : name;
  };
  const through = ({ provider }: NamedModel) =>
    list()?.adapters.find((adapter) => adapter.provider === provider)?.word ?? provider;
  return (
    <Pane title="Model" about="For the Studio’s Runs">
      <section class="model-line own" aria-label="The Studio’s own model">
        <div class="model-said">
          <Show
            when={own()}
            fallback={
              <p>
                <b>{OTHERWISE}</b>
                <Show when={list()?.otherwise}>
                  {(model) => (
                    <span class="muted">
                      {" "}
                      (<Quoted text={modelInShort(model())} />)
                    </span>
                  )}
                </Show>
              </p>
            }
          >
            {(model) => (
              <p>
                <b class="model-name">
                  <Quoted text={name(model())} />
                </b>{" "}
                <span class="muted">
                  <Quoted text={through(model())} />
                </span>
              </p>
            )}
          </Show>
          <p class="muted">Counts where neither the document nor its folder names a model.</p>
        </div>
        <Button
          ref={(element: HTMLButtonElement) => (button = element)}
          class="btn btn-outline btn-sm model-change"
          aria-expanded={isChoosing() ? "true" : "false"}
          onClick={() => (isChoosing() ? close() : setIsChoosing(true))}
        >
          {isChoosing() ? "Close the List" : "Change…"}
        </Button>
      </section>
      <Show when={isChoosing()}>
        <ModelList load={load} current={own()} otherwise={OTHERWISE} onChoose={choose} onClose={close} />
      </Show>
    </Pane>
  );
}
