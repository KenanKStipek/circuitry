import { createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type { FormOption } from "../core/core";
import { visible } from "../kit/quoted";

/** So many lines are on the page at first, and so many more whenever somebody comes near the end. */
const PART = 60;

export type OptionListProps = {
  id: string;
  options: FormOption[];
  chosen: number[];
  /** Several can be chosen. */
  isList: boolean;
  label: string;
  onChoose: (place: number) => void;
};

/** Many options: a field to search in, and the list below it. The focus stays in the field. */
export function OptionList(props: OptionListProps) {
  const { id, options, isList, label } = untrack(() => ({ ...props }));
  const words = options.map(({ label, description }) => `${label}\n${description ?? ""}`.toLowerCase());
  const [typed, setTyped] = createSignal("");
  const [most, setMost] = createSignal(PART);
  const [active, setActive] = createSignal(untrack(() => props.chosen[0] ?? 0));
  let place!: HTMLDivElement;
  let list!: HTMLDivElement;

  const found = createMemo(() => {
    const wanted = typed().toLowerCase().split(/\s+/).filter(Boolean);
    const places = [...options.keys()];
    return wanted.length === 0 ? places : places.filter((at) => wanted.every((word) => words[at]!.includes(word)));
  });
  /** The line that the keys are on: the one that was gone to, as long as it is among those that are found. */
  const at = createMemo(() => (found().includes(active()) ? active() : (found()[0] ?? -1)));
  const shown = createMemo(() => found().slice(0, Math.max(most(), found().indexOf(at()) + PART / 2)));
  const optionId = (place: number) => `${id}-option-${place}`;
  const scrollTo = (place: number) =>
    requestAnimationFrame(() => document.getElementById(optionId(place))?.scrollIntoView({ block: "nearest" }));
  const move = (by: number) => {
    const next = found()[Math.min(Math.max(found().indexOf(at()) + by, 0), found().length - 1)];
    if (next === undefined) return;
    setActive(next);
    scrollTo(next);
  };
  const search = (text: string) => {
    setTyped(text);
    setMost(PART);
    list.scrollTop = 0;
  };
  const steps: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10 };
  // On its own element, for the form around it has an Escape too, and listens there.
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key in steps) move(steps[event.key]!);
    else if (event.key === "Enter" && at() >= 0) props.onChoose(at());
    else if (event.key === "Escape" && typed()) search("");
    else return;
    event.preventDefault();
  };
  onSettled(() => {
    place.addEventListener("keydown", onKeyDown);
    if (props.chosen.length > 0) scrollTo(props.chosen[0]!);
  });

  return (
    <div class="option-list" ref={(element) => (place = element)}>
      <input
        class="palette-input"
        type="text"
        role="combobox"
        autocomplete="off"
        spellcheck="false"
        aria-label={`Search in: ${label}`}
        aria-expanded="true"
        aria-controls={`${id}-options`}
        aria-activedescendant={at() < 0 ? undefined : optionId(at())}
        placeholder={`Search in ${options.length.toLocaleString("en")}…`}
        value={typed()}
        onInput={(event) => search(event.currentTarget.value)}
      />
      <div
        ref={(element) => (list = element)}
        id={`${id}-options`}
        class="options"
        role="listbox"
        aria-label={label}
        aria-multiselectable={isList ? "true" : undefined}
        onScroll={() => {
          if (list.scrollTop + list.clientHeight > list.scrollHeight - 200)
            setMost((most) => Math.min(most + PART, options.length));
        }}
      >
        <For each={shown()}>
          {(place) => {
            const { label, description } = options[place]!;
            const isChosen = () => props.chosen.includes(place);
            return (
              <div
                id={optionId(place)}
                class={["option", { active: at() === place }]}
                role="option"
                aria-selected={isChosen() ? "true" : "false"}
                onClick={() => {
                  setActive(place);
                  props.onChoose(place);
                }}
              >
                <span class={["choice-mark", isList ? "is-tick" : "is-one"]} aria-hidden="true" />
                <span class="choice-words">
                  <span class="choice-label">{visible(label)}</span>
                  <Show when={description}>{(about) => <span class="choice-about">{visible(about())}</span>}</Show>
                </span>
              </div>
            );
          }}
        </For>
        <Show when={found().length === 0}>
          <p class="palette-empty">None of them has these letters.</p>
        </Show>
      </div>
      <p class="sr-only" role="status">
        {typed() ? `${found().length} found` : ""}
      </p>
      <Show when={props.chosen.length > 0}>
        <p class="options-chosen">
          <span class="muted">{isList ? `${props.chosen.length} chosen:` : "Chosen:"}</span>{" "}
          {props.chosen
            .slice(0, 12)
            .map((place) => visible(options[place]!.label))
            .join(", ")}
          {props.chosen.length > 12 ? " …" : ""}
        </p>
      </Show>
    </div>
  );
}
