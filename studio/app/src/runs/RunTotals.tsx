import { Show } from "solid-js";
import type { RunView } from "../core/core";
import { passOf } from "../flow/goes-on";
import { waitText } from "../questions/wait-text";
import { useStudio } from "../studio";
import { timeText } from "./clock";

/** What the run has used so far, or on the Runs screen all of the latest ones together. */
export function RunTotals() {
  const studio = useStudio();
  const { watching } = studio;
  const all = () => (studio.screen() === "runs" && watching.list()?.lines.length ? watching.list()!.totals : undefined);
  const head = () => (studio.screen() === "flow" || studio.screen() === "store" ? watching.run()?.run : undefined);
  const run = () => (head()?.from ? undefined : head()?.totals);
  return (
    <>
      <b>Totals</b>{" "}
      <Show when={all()}>
        {(all) => (
          <>
            {all().tokens} <span class="muted">across</span> {all().runs}{" "}
            <span class="muted">{all().runs === 1 ? "run" : "runs"}</span>
            <Show when={all().cost}>
              {" "}
              · <span class="muted">Cost</span> {all().cost}
            </Show>
          </>
        )}
      </Show>
      <Show when={run()}>
        {(totals) => (
          <>
            <span class="totals-part">
              <span class="muted">
                {totals().sent} {totals().received} ·
              </span>{" "}
              {totals().is_estimate ? "~" : ""}
              {totals().tokens}{" "}
              <span class="muted">
                {[totals().cached, totals().usual && `${totals().usual} of usual`].filter(Boolean).join(" ")}
              </span>
            </span>
            <span class="totals-part">
              {totals().effects} <span class="muted">Effects</span>
            </span>
            <Show when={totals().cost}>
              <span class="totals-part">
                <span class="muted">Cost</span> {totals().cost} <span class="muted">{totals().unpriced}</span>
              </span>
            </Show>
            <Show when={totals().eta && !head()?.questions}>
              <span class="totals-part">
                <span class="muted">ETA</span> {totals().eta}
              </span>
            </Show>
          </>
        )}
      </Show>
      <Show when={head()?.paused && head()}>{(head) => <WorkedAndWaited run={head()} />}</Show>
      <Show when={head()?.from && head()}>{(head) => <SinceThen run={head()} />}</Show>
      <Show when={!all() && !head()}>
        <span class="muted">no run yet</span>
      </Show>
    </>
  );
}

/** How long a run worked, and how long it only waited for a person. */
function WorkedAndWaited(props: { run: RunView["run"] }) {
  const { watching } = useStudio();
  const all = () => {
    const { started, ended } = props.run;
    return ended && started ? Date.parse(ended) - Date.parse(started) : watching.since(started);
  };
  const waited = () => {
    const { before, since } = props.run.paused!;
    return before + (since === null ? 0 : Math.max(all() - since, 0));
  };
  return (
    <>
      <span class="totals-part">
        <span class="muted">Worked</span> {timeText(all() - waited())}
      </span>
      <span class="totals-part">
        <span class="muted">Waited</span> {waitText(waited())}
      </span>
    </>
  );
}

/** What a run that goes on in an earlier one has used itself, and what it didn't pay again. */
function SinceThen(props: { run: RunView["run"] }) {
  const totals = () => props.run.totals;
  const reused = () => {
    const { steps, time, tokens, cost } = props.run.from!.reused;
    return steps === 0 ? null : [time, tokens, cost].filter(Boolean).join(", ");
  };
  return (
    <>
      <span class="muted">since {passOf(props.run.from!).replace(/^P(?=ass )/, "p")}</span> · {totals().is_estimate ? "~" : ""}
      {totals().tokens}
      <Show when={totals().cost}>
        {" "}
        · <span class="muted">Cost</span> {totals().cost} <span class="muted">{totals().unpriced}</span>
      </Show>
      <Show when={reused()}>
        {" "}
        · <span class="muted">reused</span> {reused()}
      </Show>
      <Show when={totals().eta}>
        {" "}
        · <span class="muted">ETA</span> {totals().eta}
      </Show>
    </>
  );
}
