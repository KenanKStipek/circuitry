import { Show } from "solid-js";
import type { JSX } from "@solidjs/web";

export type PaneProps = {
  title: string;
  /** What the title is about, after it: `Colors · Nord`. */
  about?: string;
  /** Shown as the pane that has the attention, also while the focus isn't in it. */
  active?: boolean;
  /** At the other end of the border: what changes how the pane shows it. */
  aside?: JSX.Element;
  children?: JSX.Element;
};

/** A panel with its title in its border, as in osi. */
export function Pane(props: PaneProps) {
  return (
    <section class={["pane", { active: props.active }]} aria-label={props.title}>
      <h2 class="pane-title">
        {props.title}
        <Show when={props.about}>{(about) => <small> · {about()}</small>}</Show>
      </h2>
      <Show when={props.aside}>
        <aside class="pane-aside">{props.aside}</aside>
      </Show>
      <div class="pane-inside">{props.children}</div>
    </section>
  );
}
