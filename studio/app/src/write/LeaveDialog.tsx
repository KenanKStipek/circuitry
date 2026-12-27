import { For, Show } from "solid-js";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";

/** Asks what becomes of changes that aren't saved, before they are left. */
export function LeaveDialog() {
  const studio = useStudio();
  const names = () => [...(studio.leaving()?.files ?? []), studio.leaving()?.theme ?? []].flat();
  return (
    <Dialog open={studio.leaving() !== null} onClose={() => studio.stay()} title="Save Your Changes?" class="leave">
      <Show
        when={names().length > 1}
        fallback={
          <p>
            <b>{names()[0]}</b> has changes that aren’t saved.
          </p>
        }
      >
        <p>These have changes that aren’t saved:</p>
        <ul>
          <For each={names()}>
            {(name) => (
              <li>
                <b>{name}</b>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-primary" autofocus data-press="off" onClick={() => studio.leaveNow("save")}>
          Save
        </Button>
        <Button class="btn btn-outline" data-press="off" onClick={() => studio.leaveNow("discard")}>
          Don’t Save
        </Button>
        <Button class="btn btn-ghost" onClick={() => studio.stay()}>
          Cancel
        </Button>
      </div>
    </Dialog>
  );
}
