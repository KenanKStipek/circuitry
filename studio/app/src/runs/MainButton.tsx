import { Show } from "solid-js";
import { Button } from "../kit/button";
import { useStudio } from "../studio";
import { isGoing } from "./on-document";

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
        <Button class="btn btn-primary main-button" data-press="off" onClick={() => studio.runDocument()}>
          ▶ Run
        </Button>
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
      <Show when={isRunShown() && !isGoing(status()) && watching.document()?.file}>
        <Button class="btn btn-primary main-button" data-press="off" onClick={() => studio.runDocument()}>
          ▶ Run Again
        </Button>
      </Show>
    </>
  );
}
