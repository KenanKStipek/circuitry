import { createMemo, For, Show } from "solid-js";
import { Pane } from "../frame/Pane";
import { JsonTree } from "../kit/JsonTree";
import { Markdown } from "../kit/Markdown";
import type { StepDetail } from "../core/core";
import { useStudio } from "../studio";
import { placeWithLoop, sinceThen } from "./goes-on";

type Shown = NonNullable<StepDetail["reply"]>;

/** The value that a person gave the step where the run began, beside the one that it had, and what came of it. */
export function OwnValuePane() {
  const { watching } = useStudio();
  const from = () => watching.run()!.run.from!;
  /** The one that was selected before can be here for a moment. */
  const detail = () => {
    const detail = watching.detail();
    return detail?.row.id === from().step ? detail : null;
  };
  const about = () => placeWithLoop(from(), detail()?.names ?? [from().place]);
  const own = () => detail()?.reply ?? detail()?.output ?? null;
  const before = () => watching.asItRan()?.reply ?? null;
  const since = createMemo(() => sinceThen(watching.run()!));
  return (
    <Pane title="Value" about={about()}>
      <Show when={before()}>
        {(value) => (
          <>
            <h3 class="sub">As it ran</h3>
            <div class="value-before" role="group" aria-label="As it ran" tabindex="0">
              <Value value={value()} />
            </div>
          </>
        )}
      </Show>
      <h3 class="sub">Edited by you</h3>
      <div class="value-own" role="group" aria-label="Edited by you" tabindex="0">
        <Show when={own()}>{(value) => <Value value={value()} />}</Show>
      </div>
      <h3 class="sub">From here on</h3>
      <ul class="since-then">
        <For each={since()} keyed={({ id, kind }) => `${kind} ${id}`} fallback={<li class="muted">Nothing yet.</li>}>
          {(line) => (
            <li class={line().kind}>
              <Line line={line()} />
            </li>
          )}
        </For>
      </ul>
      <h3 class="sub">What stays the same</h3>
      <p class="stays">
        Every step before this one is reused, not run again. <b>{watching.earlierName()}</b> is untouched: this is a new run
        beside it.
      </p>
    </Pane>
  );
}

function Line(props: { line: ReturnType<typeof sinceThen>[number] }) {
  const decision = () => (props.line.kind === "decision" ? props.line : null);
  return (
    <Show
      when={decision()}
      fallback={
        <>
          <span class="since-sign">{props.line.kind === "plan" ? "·" : "⟳"}</span> {"text" in props.line ? props.line.text : ""}
        </>
      }
    >
      {(line) => (
        <>
          <span class="since-sign">◆</span> {line().question} → <b>{line().answer}</b>
        </>
      )}
    </Show>
  );
}

function Value(props: { value: Shown }) {
  return (
    <Show when={props.value.is_json} fallback={<Markdown text={props.value.text} />}>
      <JsonTree text={props.value.text} />
    </Show>
  );
}
