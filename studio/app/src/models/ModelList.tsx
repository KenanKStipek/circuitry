import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandGroupLabel,
  CommandInput,
  CommandItem,
  CommandList,
} from "@ui-sdk/solid/command";
import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type { ModelList as Models, NamedModel } from "../core/core";
import { Button } from "../kit/button";
import { Quoted, visible } from "../kit/quoted";
import { wordsOf } from "../kit/words-of";
import { useStudio } from "../studio";
import { groupsFor, keyOf, type ModelRow } from "./models";
import { LEVELS, modelInShort, splitLevel, type Level } from "./words";

const OTHERWISE = "otherwise";

export type ModelListProps = {
  /** Asks for what there is. It takes a moment. */
  load: () => Promise<Models>;
  /** What was chosen here so far. */
  current: NamedModel | null;
  /** The line that takes the choice back, `As in the settings`. Without it there is none. */
  otherwise?: string;
  /** Null takes the choice back. */
  onChoose: (model: NamedModel | null) => void;
  /** Escape in the list closes the list, and not what it is in. Without it, that is one and the same. */
  onClose?: () => void;
};

/** The models to choose from, with a field to search in or to type any other name: wherever one chooses a model. */
export function ModelList(props: ModelListProps) {
  const { models } = useStudio();
  const [list, setList] = createSignal<Models | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [typed, setTyped] = createSignal("");
  /** The line that the person went to. Until then it is the one that is meant most likely. */
  const [gone, setGone] = createSignal<string | null>(null);
  const [level, setLevel] = createSignal<Level | null>(untrack(() => props.current && splitLevel(props.current).level));
  let place!: HTMLDivElement;
  const load = () => props.load().then(setList, (problem: unknown) => setError(wordsOf(problem)));
  onSettled(() => {
    void load();
    place.querySelector("input")?.focus({ preventScroll: true });
    // The dialog around it listens on its own element, and hears a key before Solid does.
    place.addEventListener("keydown", onKeyDown);
  });

  const search = (text: string) => {
    setTyped(text);
    setGone(null);
  };
  const groups = createMemo(() => (list() ? groupsFor(list()!, models.agents(), props.current, typed()) : []));
  const rows = createMemo(() => groups().flatMap((group) => group.rows));
  const hasOtherwise = () => list() !== null && Boolean(props.otherwise?.toLowerCase().includes(typed().trim().toLowerCase()));
  const currentKey = () => {
    const { current } = props;
    return current ? keyOf({ ...current, model: splitLevel(current).name }) : OTHERWISE;
  };
  const isThere = (key: string | null) => (key === OTHERWISE ? hasOtherwise() : rows().some((row) => row.key === key));
  const highlighted = createMemo(() => {
    if (isThere(gone())) return gone();
    if (!typed().trim() && isThere(currentKey())) return currentKey();
    // Enter takes a name that nobody knows only if one has gone to it.
    const found = rows().find(({ isTyped }) => !isTyped)?.key;
    return found ?? (isThere(OTHERWISE) ? OTHERWISE : null);
  });
  createEffect(highlighted, (key) => {
    if (key !== null) place.querySelector("[data-highlighted]")?.scrollIntoView({ block: "nearest" });
  });
  const row = () => rows().find(({ key }) => key === highlighted());
  const named = ({ provider, model, thinks }: ModelRow): NamedModel => ({
    provider,
    model: thinks && level() ? `${model}:${level()}` : model,
  });
  const choose = (key: string | null) => {
    if (key === OTHERWISE) return props.onChoose(null);
    const row = rows().find((row) => row.key === key);
    if (row) props.onChoose(named(row));
  };
  /** The form around the list has an Enter of its own, and the dialog an Escape. That goes back one thing at a time. */
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Enter" && (event.target as Element).matches("[type=radio]")) {
      event.preventDefault();
      choose(highlighted());
    } else if (event.key === "Escape" && typed()) {
      event.preventDefault();
      search("");
    } else if (event.key === "Escape" && props.onClose) {
      event.preventDefault();
      props.onClose();
    }
  };
  const news = () => [
    ...groups().flatMap(({ problem }) => (problem === null ? [] : [`${problem}.`])),
    ...(models.isAsking() ? ["Asking pi and Claude Code …"] : []),
  ];

  return (
    <div ref={(element) => (place = element)} class="models">
      <Command
        filter={false}
        autoHighlight={false}
        value={highlighted()}
        onValueChange={(key) => setGone(key)}
        query={typed()}
        onQueryChange={search}
        onAction={(key) => choose(key)}
      >
        <CommandInput
          class="palette-input"
          aria-label="Find a model, or type its name"
          placeholder="Find a model, or type its name…"
        />
        <CommandList class="models-list" aria-label="Models">
          <Show when={hasOtherwise()}>
            <CommandItem class="palette-item model-row" value={OTHERWISE} label={props.otherwise!} data-press="">
              <span class="model-row-name">{props.otherwise}</span>
              <span class="model-row-through">
                <Show when={list()?.otherwise}>{(model) => <Quoted text={modelInShort(model())} />}</Show>
                {currentKey() === OTHERWISE ? " ✓" : ""}
              </span>
            </CommandItem>
          </Show>
          <For each={groups()} keyed={({ name }) => name}>
            {(group) => (
              <>
                <Show when={group().rows.length > 0}>
                  <CommandGroup>
                    <CommandGroupLabel class="sub">{group().name}</CommandGroupLabel>
                    <For each={group().rows} keyed={({ key }) => key}>
                      {(row) => <Line row={row()} isCurrent={row().key === currentKey()} />}
                    </For>
                  </CommandGroup>
                </Show>
                <Show when={group().problem}>
                  {(problem) => (
                    // The status below says it to a screen reader, for this is no line to go to.
                    <div class="models-problem" aria-hidden="true">
                      <Show when={group().rows.length === 0}>
                        <div class="sub">{group().name}</div>
                      </Show>
                      <p>▲ {visible(problem())}.</p>
                    </div>
                  )}
                </Show>
              </>
            )}
          </For>
          <Show when={models.isAsking()}>
            <p class="models-asking" aria-hidden="true">
              Asking pi and Claude Code …
            </p>
          </Show>
        </CommandList>
        <CommandEmpty class="palette-empty">
          {list() ? "No model has these letters. A name has no spaces." : error() ? "" : "Looking for models …"}
        </CommandEmpty>
      </Command>
      <Show when={error()}>
        <p class="form-error" role="alert">
          {error()}
        </p>
      </Show>
      <p class="sr-only" role="status">
        {visible(news().join(" "))}
      </p>
      <div class="models-foot">
        <Show when={row()?.thinks}>
          <fieldset class="levels">
            <legend>Thinking</legend>
            <For each={[null, ...LEVELS]}>
              {(its) => (
                <label class="level">
                  <input
                    type="radio"
                    name="thinking"
                    class="sr-only"
                    // Said here, so that Tab goes there on macOS too.
                    tabindex="0"
                    checked={level() === its}
                    onChange={() => setLevel(its)}
                  />
                  {its ?? "As in pi’s Settings"}
                </label>
              )}
            </For>
          </fieldset>
        </Show>
        <div class="models-buttons">
          <Show when={row()}>
            {(row) => (
              <Button class="btn btn-sm" onClick={() => choose(row().key)}>
                Use <Quoted text={named(row()).model} most={40} />
              </Button>
            )}
          </Show>
          <Button
            class="btn btn-ghost btn-sm"
            disabled={models.isAsking()}
            onClick={() => {
              void load();
              void models.lookAgain();
            }}
          >
            Look Again
          </Button>
        </div>
      </div>
    </div>
  );
}

function Line(props: { row: ModelRow; isCurrent: boolean }) {
  return (
    <CommandItem class="palette-item model-row" value={props.row.key} label={props.row.model} data-press="">
      <span class="model-row-name">
        <Quoted text={props.row.model} />
      </span>
      <span class="model-row-through">
        {props.row.isTyped ? "with " : ""}
        <Quoted text={props.row.through} />
        {props.isCurrent ? " ✓" : ""}
      </span>
    </CommandItem>
  );
}
