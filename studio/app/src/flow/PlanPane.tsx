import { For, Show } from "solid-js";
import { several, countSteps } from "../drawing/words";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { visible } from "../kit/quoted";
import { YamlText } from "../write/YamlText";
import { clockText, timeText } from "../runs/clock";
import { useStudio } from "../studio";
import type { About } from "./places";

/** The run is told of a call that ended up to so many milliseconds later. */
const SOON = 50;

export type PlanPaneProps = {
  about: Extract<About, { kind: "plan" }>;
  chosen: string | null;
  onChoose: (id: string) => void;
  onShowPrompt: () => void;
};

/** The steps that a model wrote while the run went, and whether they were run. */
export function PlanPane(props: PlanPaneProps) {
  const { watching } = useStudio();
  const plans = () => props.about.plans;
  // The last one that has steps says more than "nothing is missing".
  const plan = () =>
    plans().find(({ id }) => id === props.chosen) ?? plans().findLast(({ steps }) => steps.length > 0) ?? plans().at(-1)!;
  /** Its call ended just before the plan was read. */
  const took = () => {
    const { at, row } = plan();
    const asked = watching.run()?.timeline.filter((bar) => bar.kind === "plan" && bar.row.startsWith(`${row}.`));
    const bar = asked?.findLast(({ end }) => end !== null && end <= (at ?? 0) + SOON);
    return bar?.end ? timeText(bar.end - bar.start) : null;
  };
  /** The step inside that asked is on the drawing. Here it would leave no room for the rest. */
  const by = () => [plan().name, plan().model, took()].filter(Boolean).join(" · ");
  const byAll = () => [plan().name, plan().by, plan().model, took()].filter(Boolean).join(" · ");
  const most = () => props.about.step.limits.find(({ name }) => name === "max_effects" || name === "max_steps")?.value;
  const steps = () => `${several(plan().steps.length, "step")}${most() === undefined ? "" : ` of ${most()} allowed`}`;
  const written = () => {
    const { at } = plan();
    const started = watching.run()?.run.started;
    return at === null || !started ? "while the run went" : `${clockText(Date.parse(started) + at)}, while the run went`;
  };
  const title = () => plan().pass.replace(/^./, (first) => first.toUpperCase());
  const all = () => watching.document()?.outline.steps ?? [];
  const added = () => plans().reduce((sum, { refused, steps }) => sum + (refused === null ? steps.length : 0), 0);
  return (
    <Pane title={title()} about="Written by the Model">
      <Show when={plans().length > 1}>
        <div class="plan-choice" role="group" aria-label="Plans">
          <For each={plans()} keyed={({ id }) => id}>
            {(one) => (
              <Button
                class="btn btn-outline btn-sm"
                aria-pressed={one().id === plan().id ? "true" : "false"}
                onClick={() => props.onChoose(one().id)}
              >
                {one().pass}
                <Show when={one().refused !== null}> · refused</Show>
                <Show when={one().is_done}> · done</Show>
              </Button>
            )}
          </For>
        </div>
      </Show>
      <dl class="facts">
        <dt>By</dt>
        <dd class="wraps" title={visible(byAll())}>
          {visible(by())}
        </dd>
        <dt>Written</dt>
        <dd>{written()}</dd>
        <dt>Checked</dt>
        <dd>
          <Show when={plan().refused === null} fallback={<span class="is-failed">✗ refused</span>}>
            <span class="is-done">✓ valid</span> ·{" "}
            {plan().steps.length === 0 ? (plan().is_done ? "nothing is missing" : "no steps") : steps()}
          </Show>
        </dd>
      </dl>
      <Show when={plan().refused}>
        {(why) => (
          <>
            <h3 class="sub">Why it wasn’t run</h3>
            <pre class="step-error">{why()}</pre>
          </>
        )}
      </Show>
      <h3 class="sub">{plan().steps.length > 0 ? "The steps it wrote" : "What it wrote"}</h3>
      <YamlText text={plan().text} />
      <h3 class="sub">As written, and as run</h3>
      <p class="plan-counts">
        the document <span class="faint">·</span> {several(countSteps(all()), "step")}
        <br />
        this run <span class="faint">·</span> <span class="by-model">◆ {added()} more, by the model</span>
      </p>
      <div class="pane-actions">
        <Button class="btn btn-outline" onClick={() => props.onShowPrompt()}>
          Show the Prompt
        </Button>
      </div>
    </Pane>
  );
}
