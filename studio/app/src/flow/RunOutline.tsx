import { createMemo, For, onSettled, Show } from "solid-js";
import { SIGNS, STATUS_WORDS } from "../drawing/look";
import type { Overlay } from "../drawing/overlay";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { takeFocus } from "../kit/take-focus";
import { timeText } from "../runs/clock";
import { useStudio } from "../studio";
import { outlineRows, rowFor, type Numbers, type OutlineRow } from "./outline-rows";

const NUMBER_NAMES: Record<Numbers, string> = { time: "Time", tokens: "Tokens", cost: "Cost" };

/** The document's steps with the run's numbers. It is also what the drawing says, for who can't see that. */
export function RunOutline(props: { overlay: Overlay | undefined }) {
  const studio = useStudio();
  const { watching } = studio;
  const rows = createMemo(() => {
    const [document, view] = [watching.document(), watching.run()];
    return document && view && props.overlay ? outlineRows(document.outline, view, props.overlay) : [];
  });
  const selected = createMemo(() => rowFor(rows(), watching.selected()?.step ?? null));
  return (
    <Pane
      title="Document"
      aside={
        <Button title="Time, tokens or cost (n)" onClick={() => studio.nextNumbers()}>
          {NUMBER_NAMES[studio.numbers()]}
        </Button>
      }
    >
      <Show when={watching.document()} fallback={<p class="muted">Its text is gone.</p>}>
        <Steps rows={rows()} selected={selected()} />
      </Show>
    </Pane>
  );
}

function Steps(props: { rows: OutlineRow[]; selected: string | null }) {
  const studio = useStudio();
  const { watching } = studio;
  let listbox!: HTMLDivElement;
  onSettled(() => takeFocus(listbox));
  const move = (by: number) => {
    const at = props.rows.findIndex(({ id }) => id === props.selected);
    const next = props.rows[Math.min(Math.max(at + by, 0), props.rows.length - 1)];
    if (next) watching.select(next.id);
  };
  const steps: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10, End: Infinity, Home: -Infinity };
  return (
    <div
      ref={(element) => (listbox = element)}
      class="run-outline"
      role="listbox"
      aria-label="Steps of the run"
      tabindex="0"
      aria-activedescendant={props.selected === null ? undefined : `outline-${props.selected}`}
      onKeyDown={(event) => {
        const by = steps[event.key];
        if (event.metaKey || event.ctrlKey || event.altKey) return;
        if (by !== undefined) move(by);
        // On into the drawing, where the keys go along the wires.
        else if (event.key === "Enter") studio.drawing()?.focus();
        else return;
        event.preventDefault();
      }}
    >
      <For each={props.rows} keyed={(row) => row.id}>
        {(row) => <Row row={row()} isSelected={props.selected === row().id} />}
      </For>
    </div>
  );
}

function Row(props: { row: OutlineRow; isSelected: boolean }) {
  const { watching, numbers } = useStudio();
  const row = () => props.row;
  const number = () => {
    if (row().words) return row().words;
    const since = row().since;
    return numbers() === "time" && since !== null
      ? timeText(watching.since(watching.run()?.run.started ?? null) - since)
      : row()[numbers()];
  };
  let element!: HTMLDivElement;
  const isGoingRound = () => row().sign !== SIGNS[row().status];
  return (
    <div
      ref={(own) => (element = own)}
      id={`outline-${row().id}`}
      class={["tree-row", row().status, { steers: row().steers }]}
      style={{ "--level": row().depth }}
      role="option"
      aria-selected={props.isSelected ? "true" : "false"}
      onClick={() => {
        watching.select(row().id);
        element.closest<HTMLElement>("[role=listbox]")?.focus({ preventScroll: true });
      }}
    >
      <span class="tree-sign" title={STATUS_WORDS[row().status]}>
        {row().sign}
        <span class="sr-only">{STATUS_WORDS[row().status]}</span>
      </span>
      <span class="tree-name" title={row().isWritten ? "written by the model" : undefined}>
        {row().name}
        <Show when={row().about}>{(about) => <span class={{ muted: isGoingRound() && !row().steers }}> {about()}</span>}</Show>
      </span>
      <span class="tree-aside">{number()}</span>
    </div>
  );
}
