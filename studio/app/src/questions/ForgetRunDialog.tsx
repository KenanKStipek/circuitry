import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";

/** Asks before a paused run goes with its questions. */
export function ForgetRunDialog() {
  const { answering } = useStudio();
  return (
    <Dialog open={answering.forgetting() !== null} onClose={() => answering.dontForget()} title="Forget This Run?" class="leave">
      <p>
        <b>{answering.forgetting()?.name}</b> can’t go on after that, and its question is gone. What it would have tidied up at
        its end isn’t done then.
      </p>
      <div class="pane-actions">
        <Button class="btn btn-primary" autofocus data-press="off" onClick={() => answering.forgetRun()}>
          Forget It
        </Button>
        <Button class="btn btn-ghost" onClick={() => answering.dontForget()}>
          Cancel
        </Button>
      </div>
    </Dialog>
  );
}
