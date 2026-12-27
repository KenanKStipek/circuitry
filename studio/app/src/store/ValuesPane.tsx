import { createEffect, createMemo, createSignal, For, onSettled, Show } from "solid-js";
import type { ValueRow } from "../core/core";
import { quoted } from "../flow/decision-words";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { useStudio } from "../studio";
import { groupsAround, keyOf, unfolded } from "./folding";

/** What the keys do in the Store, wherever the focus is. */
export type StoreControls = { search: () => void; focusValues: () => void };

const STEPS: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10, End: Infinity, Home: -Infinity };
const elementId = (key: string) => `value-${key}`;

/** The run's state, each value in a line. */
export function ValuesPane() {
  const studio = useStudio();
  const { watching } = studio;
  let tree!: HTMLDivElement;
  let field: HTMLInputElement | undefined;
  const [searching, setSearching] = createSignal(false);
  const [folded, setFolded] = createSignal<ReadonlySet<string>>(new Set<string>());

  const all = createMemo(() => watching.values()?.rows ?? []);
  // What is found is shown, also in a group that is folded.
  const rows = createMemo(() => (watching.search() ? all() : unfolded(all(), folded())));
  const selected = createMemo(() => {
    const key = watching.selectedValue();
    if (key === null || rows().some((row) => keyOf(row) === key)) return key;
    // It is in a group that is folded.
    const group = groupsAround(all(), key).find((row) => rows().includes(row));
    return group ? keyOf(group) : null;
  });
  const row = () => rows().find((row) => keyOf(row) === selected());

  const select = (row: ValueRow) => {
    if (row.id !== null) watching.selectValue(row.id);
  };
  const move = (by: number) => {
    const values = rows().filter(({ id }) => id !== null);
    const at = values.findIndex((row) => keyOf(row) === selected());
    const next = values[Math.min(Math.max(at + by, 0), values.length - 1)];
    if (next) select(next);
  };
  const fold = (row: ValueRow, isFolded: boolean) => {
    const next = new Set(folded());
    if (isFolded) next.add(keyOf(row));
    else next.delete(keyOf(row));
    setFolded(next);
  };
  const toggle = (row: ValueRow) => fold(row, !folded().has(keyOf(row)));
  /** Left folds a group, or goes to the one around it; right opens it, or goes on into it. */
  const sideways = (isLeft: boolean) => {
    const here = row();
    if (!here) return;
    const isOpen = here.is_group && !folded().has(keyOf(here));
    if (isLeft && !isOpen) {
      const around = groupsAround(rows(), keyOf(here))[0];
      if (around) select(around);
    } else if (here.is_group && isLeft === isOpen) fold(here, isLeft);
    else if (isOpen) move(1);
  };
  const endSearch = () => {
    setSearching(false);
    watching.searchFor("");
    tree.focus({ preventScroll: true });
  };

  createEffect(selected, (key) => {
    if (key !== null) document.getElementById(elementId(key))?.scrollIntoView({ block: "nearest" });
  });
  onSettled(() => {
    studio.setStoreControls({
      search: () => {
        setSearching(true);
        // The field is on the page after this.
        queueMicrotask(() => field?.focus());
      },
      focusValues: () => tree.focus({ preventScroll: true }),
    });
    if (!document.activeElement?.closest(".pane, [role=dialog]")) tree.focus({ preventScroll: true });
    return () => studio.setStoreControls(null);
  });

  const count = () => {
    const values = watching.values();
    return values ? `${values.count} ${values.count === 1 ? "Value" : "Values"} · What the Run Has Written` : undefined;
  };
  return (
    <Pane
      title="Store"
      about={count()}
      active
      aside={
        <Show when={watching.following() && watching.canFollow()}>
          <span class="muted">Following</span>
        </Show>
      }
    >
      <Show when={searching() || watching.search()}>
        <div class="value-search">
          <input
            ref={(element) => (field = element)}
            class="palette-input"
            type="search"
            aria-label="Search the values"
            placeholder="Search names and whole values"
            autocomplete="off"
            spellcheck="false"
            value={watching.search()}
            onInput={(event) => watching.searchFor(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") endSearch();
              else if (event.key === "Enter" || event.key === "ArrowDown") tree.focus();
              else return;
              event.preventDefault();
              event.stopPropagation();
            }}
          />
          <Button class="btn btn-ghost btn-sm" onClick={endSearch}>
            Show All
          </Button>
        </div>
      </Show>
      <div class="value-line value-heads" aria-hidden="true">
        <span>Key</span>
        <span>Written</span>
        <span>Size</span>
        <span>Value</span>
      </div>
      <div
        ref={(element) => (tree = element)}
        class="values"
        role="tree"
        aria-label="Values"
        tabindex="0"
        aria-activedescendant={selected() === null ? undefined : elementId(selected()!)}
        onKeyDown={(event) => {
          if (event.metaKey || event.ctrlKey || event.altKey) return;
          const by = STEPS[event.key];
          const here = row();
          if (by !== undefined) move(by);
          else if (event.key === "ArrowLeft" || event.key === "ArrowRight") sideways(event.key === "ArrowLeft");
          else if (event.key === "Enter" && here?.is_group) toggle(here);
          else if (event.key === "Enter") document.querySelector<HTMLElement>(".value-tabs .tab-scroll:not([hidden])")?.focus();
          else if (event.key === "Escape" && watching.search()) endSearch();
          else return;
          event.preventDefault();
        }}
      >
        <For
          each={rows()}
          keyed={keyOf}
          fallback={
            <p class="muted">
              {watching.search()
                ? `Nothing has “${watching.search()}” in it.`
                : watching.values()
                  ? "Nothing is written yet."
                  : ""}
            </p>
          }
        >
          {(row) => (
            <Row
              row={row()}
              isSelected={selected() === keyOf(row())}
              isFolded={!watching.search() && folded().has(keyOf(row()))}
              onSelect={() => select(row())}
              onToggle={() => toggle(row())}
            />
          )}
        </For>
      </div>
    </Pane>
  );
}

type RowProps = { row: ValueRow; isSelected: boolean; isFolded: boolean; onSelect: () => void; onToggle: () => void };

const SIGNS: Partial<Record<ValueRow["sign"], [sign: string, word: string]>> = {
  running: ["●", "running"],
  failed: ["✗", "failed"],
  handled: ["✗", "failed, handled"],
  decision: ["◆", "decision"],
};

function Row(props: RowProps) {
  const row = () => props.row;
  const sign = () => SIGNS[row().sign];
  return (
    <div
      id={elementId(keyOf(row()))}
      class={["value-line", "value", row().sign, { "is-group": row().is_group }]}
      style={{ "--level": row().depth }}
      role="treeitem"
      aria-level={row().depth + 1}
      aria-selected={props.isSelected ? "true" : "false"}
      aria-expanded={row().is_group ? (props.isFolded ? "false" : "true") : undefined}
      onClick={() => props.onSelect()}
      onDblClick={() => row().is_group && props.onToggle()}
    >
      <span class="value-key">
        <span
          class="value-fold"
          aria-hidden="true"
          onClick={(event) => {
            if (!row().is_group) return;
            event.stopPropagation();
            props.onToggle();
          }}
        >
          {row().is_group ? (props.isFolded ? "▸" : "▾") : ""}
        </span>
        <Show when={sign()}>
          {(sign) => (
            <span class="value-sign" title={sign()[1]}>
              {sign()[0]}
              <span class="sr-only">{sign()[1]}</span>{" "}
            </span>
          )}
        </Show>
        {row().name}
      </span>
      <span class="value-number">{row().written}</span>
      <span class="value-number">{row().size}</span>
      <span class="value-short">{quoted(row().short)}</span>
    </div>
  );
}
