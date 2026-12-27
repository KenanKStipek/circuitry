import { createMemo, createSignal, For, Show } from "solid-js";
import { Button } from "./button";

/** So many are shown at first, and with each press on "more". */
const PAGE = 100;

/** A value of JSON that can be folded, the outermost two levels open. */
export function JsonTree(props: { text: string }) {
  const parsed = createMemo((): { value: unknown } | null => {
    try {
      return { value: JSON.parse(props.text) as unknown };
    } catch {
      return null;
    }
  });
  return (
    <Show when={parsed()} fallback={<pre class="whole">{props.text}</pre>}>
      {(parsed) => (
        <div class="json">
          <Value value={parsed().value} depth={0} />
        </div>
      )}
    </Show>
  );
}

function Value(props: { name?: string; value: unknown; depth: number }) {
  const isList = () => Array.isArray(props.value);
  const inside = createMemo((): [string, unknown][] => {
    const { value } = props;
    return value !== null && typeof value === "object" ? Object.entries(value) : [];
  });
  const [open, setOpen] = createSignal(() => props.depth < 2);
  const [shown, setShown] = createSignal(PAGE);
  const name = () => (
    <Show when={props.name !== undefined}>
      <span class="json-name">{props.name}: </span>
    </Show>
  );
  const count = () =>
    `${inside().length} ${isList() ? (inside().length === 1 ? "item" : "items") : inside().length === 1 ? "key" : "keys"}`;
  return (
    <Show
      when={inside().length > 0}
      fallback={
        <div class="json-line">
          {name()}
          <span class={[`json-${props.value === null ? "null" : typeof props.value}`]}>{JSON.stringify(props.value)}</span>
        </div>
      }
    >
      <details open={open()} onToggle={(event) => setOpen(event.currentTarget.open)}>
        <summary class="json-line">
          {name()}
          <span class="faint">{count()}</span>
        </summary>
        <Show when={open()}>
          <div class="json-inside">
            <For each={inside().slice(0, shown())}>
              {([name, value]) => <Value {...(isList() ? {} : { name })} value={value} depth={props.depth + 1} />}
            </For>
            <Show when={inside().length > shown()}>
              <Button class="btn btn-ghost btn-sm" onClick={() => setShown(shown() + PAGE)}>
                {inside().length - shown()} more
              </Button>
            </Show>
          </div>
        </Show>
      </details>
    </Show>
  );
}
