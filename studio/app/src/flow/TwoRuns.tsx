import { createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type { EarlierLine } from "../core/core";
import { Button } from "../kit/button";
import { timeText } from "../runs/clock";
import { isGoing } from "../runs/on-document";
import { useStudio } from "../studio";
import { linesOf, spanOfBoth, withPlansAsOne, type RunBar } from "./goes-on";
import { lastWords } from "./lanes";
import { placeOfBar } from "./places";

const LINE = 25;
/** The line between the two, with the words about it. */
const BETWEEN = 34;
const LETTER = 7.4;
const LABEL_ROOM = 12;
/** So wide are the words to the left of the line at most. */
const WORDS = 270;

/** The earlier run and the one that goes on in it, from the point on where they part. */
export function TwoRuns(props: { earlier: EarlierLine }) {
  const studio = useStudio();
  const { watching } = studio;
  const view = () => watching.run()!;
  const from = () => view().run.from!;
  const partsAt = () => props.earlier.parts_at;
  const goes = createMemo(() => isGoing(view().run.status));
  const now = () => {
    if (goes()) return watching.since(view().run.started);
    return Math.max(0, ...view().timeline.map(({ start, end }) => end ?? start));
  };
  const span = createMemo(() => spanOfBoth(props.earlier, now(), goes()));
  const before = createMemo(() => linesOf(withPlansAsOne(props.earlier.timeline)));
  const after = createMemo(() => linesOf(view().timeline));

  let place!: HTMLDivElement;
  const [room, setRoom] = createSignal(600);
  onSettled(() => {
    const measure = () => setRoom(Math.max(place.clientWidth, 100));
    const watcher = new ResizeObserver(measure);
    watcher.observe(place);
    measure();
    return () => watcher.disconnect();
  });
  const xOf = (at: number) => (at / span()) * room();
  const top = () => before().length * LINE + BETWEEN;
  /** Near the start there is no room to the left of the line. */
  const isAtLeft = () => xOf(partsAt()) < WORDS;
  /** The same words as in the timeline of one run. The earlier one has the same steps. */
  const wordOf = createMemo(() => lastWords(watching.document()?.outline));
  const labelOf = ({ kind, name, row }: RunBar) =>
    kind === "decision" ? wordOf()(view().steps.find(({ id }) => id === row)?.step) : kind === "plan" ? "plan" : name;
  const said = () => `${from().place}, ${from().is_edited ? "edited by you" : "run again"}`;
  const same = () => (from().reused.steps > 0 ? "the same up to here, nothing paid again" : "");

  const go = (id: string) => {
    const bar = view().timeline.find((bar) => bar.id === id);
    const place = bar && placeOfBar(view(), bar);
    if (place) watching.select(place.step, place.row);
  };

  return (
    <div class="two-runs">
      <div class="run-names">
        <div style={{ height: `${top()}px` }}>
          <Button class="muted" title={`Open ${props.earlier.name}`} onClick={() => studio.openRun(props.earlier.id)}>
            {props.earlier.name}
          </Button>
        </div>
        <span class="of-now">{view().run.name}</span>
      </div>
      <div ref={(element) => (place = element)} class="both-lines" style={{ height: `${top() + after().length * LINE}px` }}>
        <Lines lines={before()} top={0} from={0} />
        <Lines lines={after()} top={top()} from={partsAt()} isNew />
        <div class="parts" style={{ left: `${xOf(partsAt())}px`, height: `${top() + LINE - 8}px` }} />
        <p class="parts-words" style={{ top: `${top() - BETWEEN + 6}px`, ...wordsAt() }}>
          {said()}
          <Show when={isAtLeft() && same()}>
            <span class="faint"> · {same()}</span>
          </Show>
        </p>
        <Show when={!isAtLeft() && same()}>
          <p class="parts-words faint" style={{ top: `${top()}px`, ...wordsAt() }}>
            {same()}
          </p>
        </Show>
      </div>
    </div>
  );

  function wordsAt() {
    return isAtLeft() ? { left: `${xOf(partsAt()) + 10}px`, right: "0" } : { right: `${room() - xOf(partsAt()) + 10}px` };
  }

  function Lines(of: { lines: RunBar[][]; top: number; from: number; isNew?: boolean }) {
    return (
      <For each={of.lines} keyed={false}>
        {(line, nth) => (
          <For each={line()} keyed={({ id }) => id}>
            {(bar) => <OneBar bar={bar()} top={of.top + nth * LINE + 2} from={of.from} isNew={of.isNew ?? false} />}
          </For>
        )}
      </For>
    );
  }

  function OneBar(of: { bar: RunBar; top: number; from: number; isNew: boolean }) {
    const left = () => xOf(of.from + of.bar.start);
    // One of the earlier run that never ended has no length.
    const end = () => of.bar.end ?? (of.isNew ? now() : of.bar.start);
    const width = () => Math.max(xOf(of.from + end()) - left() - 2, 3);
    const label = () => labelOf(of.bar);
    const title = () => {
      const { name, kind, start, end } = of.bar;
      const says = kind === "decision" ? `${name} asks` : name;
      return untrack(() => [says, end === null ? null : timeText(end - start)].filter(Boolean).join(" · "));
    };
    const look = () => ["bar", of.bar.kind, of.bar.status, { "of-now": of.isNew }] as const;
    const style = () => ({ left: `${left() + 1}px`, width: `${width()}px`, top: `${of.top}px` });
    const text = () => (width() > label().length * LETTER + LABEL_ROOM ? label() : "");
    return (
      <Show
        when={of.isNew}
        fallback={
          <span class={[...look()]} style={style()} title={title()}>
            {text()}
          </span>
        }
      >
        <button
          type="button"
          tabindex="-1"
          class={[...look()]}
          style={style()}
          aria-label={title()}
          title={title()}
          onClick={() => go(of.bar.id)}
        >
          {text()}
        </button>
      </Show>
    );
  }
}
