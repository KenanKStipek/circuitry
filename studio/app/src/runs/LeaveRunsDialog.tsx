import { Show } from "solid-js";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";

/** Asks what becomes of the runs and the tries that go, before the app quits. */
export function LeaveRunsDialog() {
  const studio = useStudio();
  const runs = () => studio.leavingRuns()?.runs.length ?? 0;
  const tries = () => studio.leavingRuns()?.tries.length ?? 0;
  const count = () => runs() + tries();
  const title = () => {
    if (tries() === 0) return count() > 1 ? "Leave the Runs Going?" : "Leave the Run Going?";
    if (runs() === 0) return count() > 1 ? "Leave the Tries Going?" : "Leave the Try Going?";
    return "Leave Them Going?";
  };
  /** `A try is`, `2 runs and a try are` */
  const what = () => {
    const several = (count: number, one: string, many: string) =>
      count === 1 ? `a ${one}` : count > 1 ? `${count} ${many}` : "";
    const words = [several(runs(), "run", "runs"), several(tries(), "try", "tries")].filter(Boolean).join(" and ");
    return `${words.replace(/^a /, "A ")} ${count() > 1 ? "are" : "is"}`;
  };
  /** Where it is when one comes back. */
  const where = () => {
    const [inList, inStep] = ["in the list", "beside the step that was tried"];
    return tries() === 0 ? inList : runs() === 0 ? inStep : `${inList}, or ${inStep},`;
  };
  return (
    <Dialog open={studio.leavingRuns() !== null} onClose={() => studio.stayWithRuns()} title={title()} class="leave">
      <p>
        {what()} still going. {count() > 1 ? "They" : "It"} can go on without the Studio, and {count() > 1 ? "are" : "is"}{" "}
        {where()} when you come back.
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
