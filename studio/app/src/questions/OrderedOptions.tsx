import { createMemo, createSignal, flush, For, Show, untrack } from "solid-js";
import type { FormOption } from "../core/core";
import { visible } from "../kit/quoted";
import type { Control, FieldProps } from "./Fields";
import { FormButton } from "./FormButton";

type OrderedProps = Control & FieldProps & { options: FormOption[]; isMany: boolean };

/** The chosen options in their order, and below them the others, unless there are many. */
export function OrderedOptions(props: OrderedProps) {
  const { state, at, id, options, isMany } = untrack(() => ({ ...props }));
  const chosen = () => props.draft().chosen;
  const rows = createMemo(() => {
    const others = isMany ? [] : [...options.keys()].filter((place) => !chosen().includes(place));
    return [...chosen(), ...others];
  });
  const [dragged, setDragged] = createSignal<number | null>(null);
  const [told, setTold] = createSignal("");
  let list!: HTMLOListElement;

  /** A row that moves on the page loses the focus. */
  const keepFocus = (change: () => void) => {
    const had = document.activeElement as HTMLElement | null;
    change();
    flush();
    if (had && list.contains(had) && !(had as HTMLButtonElement).disabled) had.focus();
  };
  const move = (place: number, by: number) => {
    keepFocus(() => state.move(at, place, by));
    const now = state.newest()[at]!.chosen;
    setTold(`${visible(options[place]!.label)}: ${now.indexOf(place) + 1} of ${now.length}`);
  };
  const toggle = (place: number) => keepFocus(() => state.choose(at, place));
  /** Where the pointer is among the chosen ones: before the first row whose middle is below it. */
  const drag = (place: number, y: number) => {
    const items = [...list.children].slice(0, chosen().length);
    const over = items.findIndex((item) => {
      const { top, height } = item.getBoundingClientRect();
      return y < top + height;
    });
    const to = over < 0 ? items.length - 1 : over;
    const from = state.newest()[at]!.chosen.indexOf(place);
    if (to !== from) move(place, to - from);
  };

  return (
    <>
      <ol class="ordered" ref={(element) => (list = element)} aria-label="In this order">
        <For each={rows()}>
          {(place) => {
            const number = () => chosen().indexOf(place) + 1;
            const { label, description } = options[place]!;
            return (
              <li
                class={{ chosen: number() > 0, dragged: dragged() === place }}
                onKeyDown={(event) => {
                  const by = event.altKey ? { ArrowUp: -1, ArrowDown: 1 }[event.key] : undefined;
                  if (by === undefined || number() === 0) return;
                  event.preventDefault();
                  move(place, by);
                }}
              >
                <label class="choice">
                  <input
                    type="checkbox"
                    name={`${id}-${place}`}
                    class="sr-only"
                    tabindex="0"
                    checked={number() > 0}
                    aria-describedby={`${id}-keys`}
                    onChange={() => toggle(place)}
                  />
                  <span class="order-number" aria-hidden="true">
                    {number() || "·"}
                  </span>
                  <span class="choice-words">
                    <span class="choice-label">{visible(label)}</span>
                    <Show when={description}>{(about) => <span class="choice-about">{visible(about())}</span>}</Show>
                  </span>
                </label>
                <Show when={number() > 0}>
                  <span class="order-buttons">
                    <FormButton
                      class="btn btn-ghost btn-sm"
                      aria-label={`Move ${visible(label)} Up`}
                      disabled={number() === 1}
                      onClick={() => move(place, -1)}
                    >
                      ↑
                    </FormButton>
                    <FormButton
                      class="btn btn-ghost btn-sm"
                      aria-label={`Move ${visible(label)} Down`}
                      disabled={number() === chosen().length}
                      onClick={() => move(place, 1)}
                    >
                      ↓
                    </FormButton>
                    <span
                      class="order-handle"
                      title="Drag it to its place"
                      aria-hidden="true"
                      onPointerDown={(event) => {
                        event.preventDefault();
                        // The row can be taken off the page and put back while it moves, so the window hears of the pointer.
                        const onMove = ({ clientY }: PointerEvent) => drag(place, clientY);
                        const onUp = () => {
                          setDragged(null);
                          window.removeEventListener("pointermove", onMove);
                          window.removeEventListener("pointerup", onUp);
                          window.removeEventListener("pointercancel", onUp);
                        };
                        setDragged(place);
                        window.addEventListener("pointermove", onMove);
                        window.addEventListener("pointerup", onUp);
                        window.addEventListener("pointercancel", onUp);
                      }}
                    >
                      ⠿
                    </span>
                  </span>
                </Show>
              </li>
            );
          }}
        </For>
      </ol>
      <p id={`${id}-keys`} class="field-keys">
        Drag them, or move them with <kbd>alt</kbd> and <kbd>↑</kbd> <kbd>↓</kbd>.
      </p>
      <p class="sr-only" role="status">
        {told()}
      </p>
    </>
  );
}
