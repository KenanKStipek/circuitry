import { Show } from "solid-js";
import { COMMANDS } from "../commands/commands";
import { showKeys } from "../commands/keys";
import { Button } from "../kit/button";
import { visible } from "../kit/quoted";
import { modelInShort } from "../models/words";
import { useStudio } from "../studio";
import { isOver } from "./on-document";

/** The one thing that one comes to a screen for: run, stop, run again, open. */
export function MainButton() {
  const studio = useStudio();
  const { watching, writing } = studio;
  const status = () => watching.run()?.run.status;
  const isRunShown = () => studio.screen() === "flow" || studio.screen() === "store";
  return (
    <>
      <Show when={studio.screen() === "runs"}>
        <Button class="btn btn-primary main-button" onClick={() => studio.openFolder()}>
          Open…
        </Button>
      </Show>
      <Show when={studio.screen() === "write" && writing.documentPath() !== null}>
        <RunButton name="Run" />
      </Show>
      <Show when={studio.screen() === "try"}>
        <Button class="btn btn-primary main-button" data-press="off" onClick={() => studio.trying.try()}>
          ▶ {studio.trying.tries().length > 0 ? "Try Again" : "Try"}
        </Button>
      </Show>
      <Show when={isRunShown() && watching.canStop()}>
        <Button class="btn main-button stop" data-press="off" onClick={() => watching.stop()}>
          ■ {status() === "stopping" ? "End Now" : "Stop"}
        </Button>
      </Show>
      <Show when={studio.screen() === "flow" && studio.pausedHere()?.answered}>
        {(answered) => (
          <Button
            class="btn btn-primary main-button"
            data-press="off"
            disabled={studio.answering.starting() !== null}
            onClick={() => studio.answering.goOn(answered())}
          >
            ▶ Go On
          </Button>
        )}
      </Show>
      <Show when={isRunShown() && isOver(status()) && watching.document()?.file}>
        <RunButton name="Run Again" />
      </Show>
    </>
  );
}

const keysOf = (id: string) => COMMANDS.find((command) => command.id === id)!.keys!;

/** Runs the document at once, with the model of the last time, or, by the small button beside it, with another one. */
function RunButton(props: { name: string }) {
  const studio = useStudio();
  const hint = () => {
    const model = studio.nextModel();
    return model ? `With ${visible(modelInShort(model))}` : undefined;
  };
  return (
    <span
      class="main-button main-pair"
      onPointerEnter={() => studio.lookAtNextModel()}
      onFocusIn={() => studio.lookAtNextModel()}
    >
      <Button class="btn btn-primary" data-press="off" title={hint()} onClick={() => studio.runDocument()}>
        ▶ {props.name}
      </Button>
      <Button
        class="btn btn-primary main-with"
        aria-label="Run With…"
        aria-haspopup="dialog"
        title={`Run With… (${showKeys(keysOf("run.with"), studio.info.platform)})`}
        onClick={() => studio.runDocument(true)}
      >
        ▾
      </Button>
    </span>
  );
}
