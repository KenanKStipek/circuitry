import { Show } from "solid-js";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";

/** Asks what becomes of the runs that go, before the app quits. */
export function LeaveRunsDialog() {
  const studio = useStudio();
  const count = () => studio.leavingRuns()?.runs.length ?? 0;
  return (
    <Dialog
      open={studio.leavingRuns() !== null}
      onClose={() => studio.stayWithRuns()}
      title={count() > 1 ? "Leave the Runs Going?" : "Leave the Run Going?"}
      class="leave"
    >
      <p>
        {count() > 1 ? `${count()} runs are still going. They` : "A run is still going. It"} can go on without the Studio, and
        {count() > 1 ? " are" : " is"} in the list when you come back.
      </p>
      <Show when={studio.leavingRuns()?.problem}>
        {(problem) => (
          <p class="form-error" role="alert">
            {problem()}
          </p>
        )}
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-primary" autofocus data-press="off" onClick={() => studio.leaveRuns("going")}>
          {count() > 1 ? "Leave Them Running" : "Leave It Running"}
        </Button>
        <Button class="btn btn-outline" data-press="off" onClick={() => studio.leaveRuns("stop")}>
          {count() > 1 ? "Stop Them" : "Stop It"}
        </Button>
        <Button class="btn btn-ghost" onClick={() => studio.stayWithRuns()}>
          Cancel
        </Button>
      </div>
    </Dialog>
  );
}
