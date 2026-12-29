import { Resizable, ResizableHandle, ResizablePanel } from "@ui-sdk/solid/resizable";
import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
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
  /** Other sizes for as long as this is given, remembered under a name of their own. */
  instead?: { id: string; sizes: number[] } | null;
};

/**
 * Panes side by side, or one above the other. The room between them is the handle: drag it, or
 * focus it and use the arrow keys. The sizes are remembered.
 */
export function Split(props: SplitProps) {
  const studio = useStudio();
  const id = () => props.instead?.id ?? props.id;
  const sizes = () => {
    const saved = studio.settings().panes[id()];
    if (saved?.length === props.parts.length) return saved;
    return props.instead?.sizes ?? props.parts.map((part) => part.size);
  };
  const [layout, setLayout] = createSignal(sizes);
  return (
    <Resizable
      class="split"
      orientation={props.orientation ?? "horizontal"}
      layout={layout()}
      onLayoutChange={(layout) => setLayout(layout)}
      onLayoutCommit={(layout) => studio.rememberPanes(id(), layout)}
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
