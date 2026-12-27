import { Show } from "solid-js";
import { runCommand } from "../commands/commands";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";

/** Which electricity there is, at the end of the totals. An older one can be replaced from there. */
export function ElectricityLine() {
  const studio = useStudio();
  return (
    <Show when={studio.electricity.line()}>
      {(line) => (
        <span class="electricity-line">
          <Show when={studio.electricity.older()} fallback={line()}>
            <Button onClick={() => runCommand("electricity.replace", studio)}>
              <span class="warning">▲</span> {line()}
            </Button>
          </Show>
        </span>
      )}
    </Show>
  );
}

/** Asks before somebody else's electricity is replaced, and says once how a terminal finds the app's own. */
export function ElectricityDialogs() {
  const { electricity } = useStudio();
  return (
    <>
      <Dialog
        open={electricity.asking()}
        onClose={() => electricity.notNow()}
        title="Replace the Older electricity?"
        class="electricity"
      >
        <Show when={electricity.older()}>
          {(older) => (
            <>
              <p>
                <b>{older().place}</b> {older().version ? `is electricity ${older().version}` : "doesn’t say its version"}. This
                Studio brings <b>{older().ours}</b>.
              </p>
              <p class="muted">The Studio didn’t put the older one there, so it only replaces it if you say so.</p>
              <div class="pane-actions">
                <Button class="btn btn-primary" data-press="off" onClick={() => electricity.answer(true)}>
                  Replace It with {older().ours}
                </Button>
                <Button class="btn btn-outline" autofocus data-press="off" onClick={() => electricity.answer(false)}>
                  Keep {older().version ?? "It"}
                </Button>
              </div>
            </>
          )}
        </Show>
      </Dialog>
      <Dialog
        open={electricity.advice() !== null}
        onClose={() => electricity.adviceRead()}
        title="Use electricity in a Terminal"
        class="electricity"
      >
        <Show when={electricity.advice()}>
          {(advice) => (
            <>
              <p>
                The Studio finds <b>electricity</b>, but your shell doesn’t look in <b>{advice().folder}</b>.{" "}
                <Show when={advice().file} fallback="To use it in a terminal too, run this once:">
                  {(file) => (
                    <>
                      To use it in a terminal too, add this line to <b>{file()}</b>:
                    </>
                  )}
                </Show>
              </p>
              <pre>
                <code>{advice().line}</code>
              </pre>
              <div class="pane-actions">
                <Button class="btn btn-primary" autofocus onClick={() => electricity.adviceRead()}>
                  OK
                </Button>
              </div>
            </>
          )}
        </Show>
      </Dialog>
    </>
  );
}
