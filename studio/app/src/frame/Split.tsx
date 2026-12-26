import { Resizable, ResizableHandle, ResizablePanel } from "@ui-sdk/solid/resizable";
import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import { useStudio } from "../studio";

export type SplitPart = {
  /** For the handle after it: "Resize Themes". */
  name: string;
  /** Its size at first, in percent. All of them add up to 100. */
  size: number;
  /** Never smaller, like `280px`. */
  min: `${number}px`;
  content: () => JSX.Element;
};

export type SplitProps = {
  /** What the sizes are remembered under. */
  id: string;
  orientation?: "horizontal" | "vertical";
  parts: SplitPart[];
};

/**
 * Panes side by side, or one above the other. The room between them is the handle: drag it, or
 * focus it and use the arrow keys. The sizes are remembered.
 */
export function Split(props: SplitProps) {
  const studio = useStudio();
  const sizes = () => {
    const saved = studio.settings().panes[props.id];
    return saved?.length === props.parts.length ? saved : props.parts.map((part) => part.size);
  };
  return (
    <Resizable
      class="split"
      orientation={props.orientation ?? "horizontal"}
      defaultLayout={sizes()}
      onLayoutCommit={(layout) => studio.rememberPanes(props.id, layout)}
    >
      <For each={props.parts}>
        {(part, index) => (
          <>
            <ResizablePanel id={`${props.id}-${part.name.toLowerCase()}`} class="split-part" minSize={part.min}>
              {part.content()}
            </ResizablePanel>
            <Show when={index() < props.parts.length - 1}>
              <ResizableHandle class="split-handle" aria-label={`Resize ${part.name}`} />
            </Show>
          </>
        )}
      </For>
    </Resizable>
  );
}
