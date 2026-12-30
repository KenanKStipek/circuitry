import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type { EarlierLine } from "../core/core";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { clockText, timeText } from "../runs/clock";
import { isGoing } from "../runs/on-document";
import { RUN_STATUS } from "../runs/status";
import { useStudio } from "../studio";
import { lanesOf, spanOf, ticksOf, wordsOf, type LaneBar } from "./lanes";
import { placeOfBar } from "./places";
import { TwoRuns } from "./TwoRuns";

const LINE = 26;
const MOST_ZOOM = 200;
/** About the width of a letter in a bar, and the room beside its label. */
const LETTER = 7.4;
const LABEL_ROOM = 12;

/** The calls of the run that is open. One that goes on in another is beside that, until all of its own are wanted. */
export function TimelinePane() {
  const { watching } = useStudio();
  const [isAlone, setIsAlone] = createSignal(false);
  return (
    <Show when={watching.earlier()} fallback={<EveryCall />}>
      {(earlier) => (
        <Show when={isAlone()} fallback={<BesideTheEarlier earlier={earlier()} onAlone={() => setIsAlone(true)} />}>
          <EveryCall onBeside={() => setIsAlone(false)} />
        </Show>
      )}
    </Show>
  );
}

function BesideTheEarlier(props: { earlier: EarlierLine; onAlone: () => void }) {
  return (
    <Pane title="Timeline" about="Two Runs, One Past" aside={<Button onClick={() => props.onAlone()}>Every Call</Button>}>
      <TwoRuns earlier={props.earlier} />
    </Pane>
  );
}

/** Every call as a bar, to scale: what took how long, what ran side by side, what waited. */
function EveryCall(props: { onBeside?: (() => void) | undefined }) {
  const { watching } = useStudio();
  const view = () => watching.run()!;
  const head = () => view().run;
  const goes = createMemo(() => isGoing(head().status));
  const lanes = createMemo(() => lanesOf(view(), watching.document()?.outline));
  /** The clock while it goes, and then how long the run took. */
  const now = () => (goes() ? watching.since(head().started) : ended());
  const ended = createMemo(() => {
    const { started, ended } = head();
    const last = Math.max(0, ...view().timeline.map(({ start, end }) => end ?? start));
    return started && ended ? Math.max(Date.parse(ended) - Date.parse(started), last) : last;
  });
  const span = createMemo(() => spanOf(now(), goes()));

  const [scroller, setScroller] = createSignal<HTMLElement>();
  const [room, setRoom] = createSignal(600);
  const [zoom, setZoom] = createSignal(1);
  const width = () => room() * zoom();
  const xOf = (at: number) => (at / span()) * width();
  /** The last one may have no room for its words. */
  const ticks = createMemo(() => ticksOf(span(), width()).filter(({ at }) => xOf(at) < width() - 16));

  /** Keeps the time at `x` where it is. */
  const zoomTo = (next: number, x = room() / 2) => {
    const box = scroller();
    if (!box) return;
    const to = Math.min(Math.max(next, 1), MOST_ZOOM);
    const at = (box.scrollLeft + x) / zoom();
    setZoom(to);
    requestAnimationFrame(() => (box.scrollLeft = at * to - x));
  };
  const onWheel = (event: WheelEvent) => {
    // A pinch on a trackpad comes as a wheel with Control.
    if (!event.ctrlKey) return;
    event.preventDefault();
    zoomTo(
      zoom() * Math.exp(-event.deltaY / 200),
      event.clientX - (event.currentTarget as HTMLElement).getBoundingClientRect().left,
    );
  };
  onSettled(() => {
    const box = untrack(scroller)!;
    const measure = () => setRoom(Math.max(box.clientWidth, 100));
    const watcher = new ResizeObserver(measure);
    watcher.observe(box);
    measure();
    box.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      watcher.disconnect();
      box.removeEventListener("wheel", onWheel);
    };
  });
  // Zoomed in, the work goes out of view.
  createEffect(
    () => (watching.following() && goes() && zoom() > 1 ? xOf(now()) : null),
    (x) => {
      const box = scroller();
      if (box && x !== null && (x > box.scrollLeft + box.clientWidth - 20 || x < box.scrollLeft)) {
        box.scrollLeft = x - box.clientWidth * 0.6;
      }
    },
  );

  const mark = () => {
    // How long the person takes says nothing of the work.
    if (head().status === "paused") return RUN_STATUS.paused.word;
    const at = goes() ? watching.clock() : head().ended ? Date.parse(head().ended!) : null;
    return [
      `${goes() ? "Now" : RUN_STATUS[head().status].word} ${at === null ? "" : clockText(at)}`.trim(),
      head().time ?? timeText(now()),
    ].join(" · ");
  };
  /** Its words stand where there is room for them. */
  const isAtRight = () => xOf(now()) > width() - 210;

  return (
    <Pane
      title="Timeline"
      about="Every Call"
      aside={
        <>
          <Show when={props.onBeside}>{(show) => <Button onClick={() => show()()}>Two Runs</Button>}</Show>
          <Button aria-label="Zoom out" title="Zoom out" disabled={zoom() <= 1} onClick={() => zoomTo(zoom() / 1.6)}>
            −
          </Button>
          <Button aria-label="Zoom in" title="Zoom in (Ctrl and the wheel)" onClick={() => zoomTo(zoom() * 1.6)}>
            +
          </Button>
        </>
      }
    >
      <div class="timeline">
        <ul class="lane-names">
          <For each={lanes()} keyed={(lane) => lane.id}>
            {(lane) => (
              <li style={{ height: `${lane().lines * LINE}px` }} title={lane().name}>
                {lane().name}
              </li>
            )}
          </For>
        </ul>
        <div class="lanes-scroll" ref={setScroller}>
          <div class="lanes" style={{ width: `${width()}px` }}>
            <For each={ticks()} keyed={(tick) => tick.at}>
              {(tick) => (
                <span class="tick" style={{ left: `${xOf(tick().at)}px` }} aria-hidden="true">
                  <span>{tick().text}</span>
                </span>
              )}
            </For>
            <For each={lanes()} keyed={(lane) => lane.id}>
              {(lane) => (
                <div class="lane" style={{ height: `${lane().lines * LINE}px` }} role="group" aria-label={lane().name}>
                  <For each={lane().bars} keyed={({ bar }) => bar.id}>
                    {(bar) => <OneBar lane={bar()} xOf={xOf} now={now} />}
                  </For>
                </div>
              )}
            </For>
            <div class="now" style={{ left: `${xOf(now())}px` }}>
              <span class={{ "at-right": isAtRight() }}>{mark()}</span>
            </div>
          </div>
        </div>
      </div>
      <Show when={lanes().length === 0}>
        <p class="muted">Nothing was called yet.</p>
      </Show>
    </Pane>
  );
}

function OneBar(props: { lane: LaneBar; xOf: (at: number) => number; now: () => number }) {
  const { watching } = useStudio();
  const bar = () => props.lane.bar;
  const left = () => props.xOf(bar().start);
  const width = () => Math.max(props.xOf(bar().end ?? props.now()) - left() - 2, 3);
  const isSelected = () => watching.selected()?.row === bar().row && (bar().kind === "call" || bar().kind === "question");
  const started = () => Date.parse(watching.run()?.run.started ?? "");
  const title = () => untrack(() => wordsOf(props.lane, watching.run()!, (at) => clockText(started() + at)));
  return (
    <button
      type="button"
      tabindex="-1"
      class={["bar", bar().kind, bar().status, { selected: isSelected() }]}
      style={{ left: `${left() + 1}px`, width: `${width()}px`, top: `${props.lane.line * LINE + 2}px` }}
      aria-label={title()}
      title={title()}
      onClick={() => {
        const place = placeOfBar(watching.run()!, bar());
        if (place) watching.select(place.step, place.row);
      }}
    >
      {width() > props.lane.label.length * LETTER + LABEL_ROOM ? props.lane.label : ""}
    </button>
  );
}
