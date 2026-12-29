import { For, Show, untrack } from "solid-js";
import { matchesKeys } from "../commands/keys";
import { visible } from "../kit/quoted";
import { useStudio } from "../studio";
import { FormView } from "./FormView";
import type { Previewed } from "./previewing";

/** The form of the step that somebody writes, as a run will show it. */
export function FormPreview(props: { shown: Previewed }) {
  const { info, writing } = useStudio();
  return (
    <section class="form-preview" aria-label="Its Form">
      <h3 class="sub">Its Form, to Try. Nothing Is Sent.</h3>
      <For each={props.shown.problems}>
        {(problem) => (
          <p class="form-error" role="alert">
            ✗ {visible(problem)}
          </p>
        )}
      </For>
      <Show when={props.shown.isOpen}>
        <p class="muted">Where it has a template, the run shows what that gives.</p>
      </Show>
      <Show when={props.shown.state} keyed>
        {(state) => {
          const form = untrack(() => state);
          return (
            <FormView
              state={form}
              onAnswer={() => void form.next()}
              onLater={() => writing.textElement()?.focus()}
              isMod={(event) => matchesKeys(event, "mod+enter", info.platform)}
            />
          );
        }}
      </Show>
    </section>
  );
}
