import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show, untrack } from "solid-js";
import type { Outline } from "../core/core";
import {
  ANSWER_ROOM,
  FOLD_ROOM,
  HEAD_GAP,
  HEAD_START,
  lineRoom,
  MOST_PASS_MARKS,
  PASS_MARK,
  QUESTION_START,
  STEP_START,
} from "./box-words";
import { layout, type Box, type Label, type Layout, type Wire } from "./layout";
import { lineOf, lookOf, sentenceOf, SIGNS, tooltipOf, wasGone } from "./look";
import { canvasMeasure, cut, drawingFontsLoaded, type Measure } from "./measure";
import { isStep, moveAlong, stepInto, stepOut } from "./moves";
import type { Overlay, StepId } from "./overlay";
import { passNote } from "./words";

export type DrawingProps = {
  outline: Outline;
  /** A run on the document. */
  overlay?: Overlay;
  selected: StepId | null;
  onSelect: (id: StepId) => void;
  /** Enter, or a double click, on a step that holds no others. */
  onEnter?: (id: StepId) => void;
  /** What it is a drawing of, for a screen reader. */
  label: string;
  /** For the commands that are about the drawing. Called with `null` when it is gone. */
  onControls?: (controls: DrawingControls | null) => void;
  measure?: Measure;
};

export type DrawingControls = {
  /** Whether it is larger than its pane, so that it can be made to fit. */
  isLarger: () => boolean;
  /** Gives the keys to the step that is selected. */
  focus: () => void;
  /** As small as it must be to be seen whole, or, if it is, in its own size again. */
  toggleFit: () => void;
};

const MOST_ZOOM = 2;
/** Moving the mouse less than this, with its button down, is a click. */
const DRAG_STARTS = 4;

/**
 * The drawing of a document, with a run on it or without. A click or the arrow keys select a step,
 * Enter and Escape go into a frame and out of it, and the space bar, the mark before its name, or a
 * double click on the name, folds one.
 */
export function Drawing(props: DrawingProps) {
  const [pane, setPane] = createSignal<HTMLElement>();
  const [svg, setSvg] = createSignal<SVGSVGElement>();
  const [room, setRoom] = createSignal({ width: 0, height: 0 });
  const [folded, setFolded] = createSignal<Record<StepId, boolean>>({});
  const [zoom, setZoom] = createSignal(1);
  // Measured again once the typeface is there.
  const [measure, setMeasure] = createSignal<Measure>(() => untrack(() => props.measure) ?? canvasMeasure());

  // A run changes the overlay many times a second. The layout only depends on these parts of it.
  const shape = createMemo(() => shapeOf(props.overlay), { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) });
  const drawn = createMemo((): Layout =>
    layout(props.outline, shape(), room().width || 900, { measure: measure(), folded: folded() }),
  );
  const byId = createMemo(() => new Map(drawn().boxes.map((box) => [box.id, box])));
  const wiresById = createMemo(() => new Map(drawn().wires.map((wire) => [wire.id, wire])));
  const boxOf = (id: StepId) => byId().get(id);
  // By id, so that a step that stays keeps its element.
  const same = { equals: (a: string[], b: string[]) => a.length === b.length && a.every((id, index) => id === b[index]) };
  const boxIds = createMemo(() => drawn().boxes.map(({ id }) => id), same);
  const frameIds = createMemo(() => drawn().boxes.flatMap(({ id, shape }) => (shape === "frame" ? [id] : [])), same);
  const wireIds = createMemo(() => drawn().wires.map(({ id }) => id), same);

  const wireGone = (wire: Wire | undefined) =>
    props.overlay !== undefined && wire !== undefined && wasGone(wire, drawn(), boxOf, props.overlay);
  /** A word at a wire looks as the wire does. As the document is written, every way is open. */
  const labelGone = ({ of, kind }: Label) =>
    !props.overlay || wireGone(drawn().wires.find((wire) => wire.id === of || (wire.from === of && wire.kind === kind)));

  const fitting = () => Math.min(1, room().width / drawn().size.width, room().height / drawn().size.height);
  const isLarger = () => room().width > 0 && fitting() < 1;
  const scale = () => (isLarger() ? Math.max(zoom(), fitting()) : 1);

  const elementOf = (id: StepId) =>
    Array.from(svg()?.querySelectorAll<SVGGElement>("[data-step]") ?? []).find((element) => element.dataset.step === id);
  const tabStop = () => (props.selected !== null && byId().has(props.selected) ? props.selected : drawn().boxes.find(isStep)?.id);

  const select = (id: StepId | undefined) => {
    if (id === undefined) return;
    props.onSelect(id);
    elementOf(id)?.focus({ preventScroll: true });
  };
  const fold = (id: StepId) => {
    const box = boxOf(id);
    if (box?.foldable) setFolded({ ...folded(), [id]: !box.folded });
  };
  const goInto = (id: StepId) => {
    const box = boxOf(id);
    if (box?.folded) fold(id);
    else if (box?.shape === "frame") select(stepInto(drawn(), id));
    else props.onEnter?.(id);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const here = (event.target as Element).closest<SVGGElement>("[data-step]")?.dataset.step;
    if (here === undefined) return;
    if (event.key === "Enter") goInto(here);
    else if (event.key === " ") {
      select(here);
      fold(here);
    } else if (event.key.startsWith("Arrow")) select(moveAlong(drawn(), here, event.key));
    else if (event.key === "Escape" && stepOut(drawn(), here) !== undefined) select(stepOut(drawn(), here));
    else return;
    event.preventDefault();
  };

  // Keeps the point under the mouse where it is.
  const zoomTo = (next: number, x: number, y: number) => {
    const box = pane();
    if (!box) return;
    const before = scale();
    const to = Math.min(Math.max(next, fitting()), MOST_ZOOM);
    const at = { x: (box.scrollLeft + x) / before, y: (box.scrollTop + y) / before };
    setZoom(to);
    requestAnimationFrame(() => box.scrollTo(at.x * to - x, at.y * to - y));
  };
  const onWheel = (event: WheelEvent) => {
    // A pinch on a trackpad comes as a wheel with Control.
    if (!event.ctrlKey || !isLarger()) return;
    event.preventDefault();
    const { left, top } = pane()!.getBoundingClientRect();
    zoomTo(scale() * Math.exp(-event.deltaY / 200), event.clientX - left, event.clientY - top);
  };

  let drag: { x: number; y: number; left: number; top: number; moved: boolean } | null = null;
  const onPointerDown = (event: PointerEvent) => {
    const box = pane();
    if (!box || event.button !== 0 || event.pointerType !== "mouse" || !isLarger()) return;
    drag = { x: event.clientX, y: event.clientY, left: box.scrollLeft, top: box.scrollTop, moved: false };
  };
  const onPointerMove = (event: PointerEvent) => {
    if (!drag) return;
    if (!(event.buttons & 1)) return void (drag = null);
    const [x, y] = [event.clientX - drag.x, event.clientY - drag.y];
    if (!drag.moved && Math.hypot(x, y) < DRAG_STARTS) return;
    if (!drag.moved) pane()?.setPointerCapture(event.pointerId);
    drag.moved = true;
    pane()?.scrollTo(drag.left - x, drag.top - y);
  };
  const onClick = (event: MouseEvent) => {
    const wasDragged = drag?.moved;
    drag = null;
    if (wasDragged) return;
    const target = event.target as Element;
    const id = target.closest<SVGGElement>("[data-step]")?.dataset.step;
    select(id);
    if (id !== undefined && target.closest(".drawing-fold")) fold(id);
  };
  const onDblClick = (event: MouseEvent) => {
    const target = event.target as Element;
    const id = target.closest<SVGGElement>("[data-step]")?.dataset.step;
    // Each of the two clicks on the mark has done something already.
    if (id === undefined || target.closest(".drawing-fold")) return;
    if (target.closest(".drawing-head")) fold(id);
    else goInto(id);
  };

  onSettled(() => {
    const initialPane = pane()!;
    const watcher = new ResizeObserver(() => setRoom({ width: initialPane.clientWidth, height: initialPane.clientHeight }));
    watcher.observe(initialPane);
    setRoom({ width: initialPane.clientWidth, height: initialPane.clientHeight });
    // Not onWheel: only a listener that says so may keep the page from zooming.
    initialPane.addEventListener("wheel", onWheel, { passive: false });
    if (!props.measure) void drawingFontsLoaded().then(() => setMeasure(() => canvasMeasure()));
    props.onControls?.({
      isLarger,
      focus: () => elementOf(tabStop() ?? "")?.focus({ preventScroll: true }),
      toggleFit: () => setZoom(scale() > fitting() ? fitting() : 1),
    });
    return () => {
      watcher.disconnect();
      initialPane.removeEventListener("wheel", onWheel);
    };
  });
  onCleanup(() => props.onControls?.(null));

  // What is selected elsewhere, in the outline or by a run, is brought into view.
  createEffect(
    () => props.selected,
    (id) => {
      if (id !== null) elementOf(id)?.scrollIntoView({ block: "nearest", inline: "nearest" });
    },
  );

  return (
    <div ref={setPane} class={["drawing", { larger: isLarger() }]} onPointerDown={onPointerDown} onPointerMove={onPointerMove}>
      {/* A step is selected when the mouse button comes up: until then it may be a drag. */}
      <svg
        ref={setSvg}
        class={{ "of-run": props.overlay !== undefined }}
        data-press="off"
        role="group"
        aria-label={props.label}
        width={drawn().size.width * scale()}
        height={drawn().size.height * scale()}
        viewBox={`0 0 ${drawn().size.width} ${drawn().size.height}`}
        onKeyDown={onKeyDown}
        onClick={onClick}
        onDblClick={onDblClick}
      >
        <g aria-hidden="true">
          <For each={frameIds()}>
            {(id) => {
              const box = createMemo<Box>((last) => boxOf(id) ?? last!);
              return (
                <rect
                  class={["drawing-ground", { running: lookOf(props.overlay, id)?.status === "running" }]}
                  x={box().x}
                  y={box().y}
                  width={box().width}
                  height={box().height}
                  rx="11"
                />
              );
            }}
          </For>
          <For each={wireIds()}>
            {(id) => {
              const wire = createMemo<Wire>((last) => wiresById().get(id) ?? last!);
              const gone = createMemo(() => wireGone(wire()));
              return (
                <g class={["drawing-wire", wire().kind, { gone: gone() }]}>
                  <path d={wire().path} />
                  <Show when={boxOf(wire().to)?.shape !== "bar"}>
                    <path d={wire().head} />
                  </Show>
                </g>
              );
            }}
          </For>
          <For each={drawn().labels}>
            {(label) => (
              <text class={["drawing-label", label.kind, { gone: labelGone(label) }]} x={label.x} y={label.y}>
                {label.text}
              </text>
            )}
          </For>
        </g>
        <For each={boxIds()}>
          {(id) => (
            <BoxShape
              box={boxOf(id)}
              overlay={props.overlay}
              selected={props.selected === id}
              tabStop={tabStop() === id}
              measure={measure()}
            />
          )}
        </For>
      </svg>
    </div>
  );
}

/** What the layout needs of an overlay: which steps a model wrote, and where it planned again. */
function shapeOf(overlay: Overlay | undefined): Overlay | undefined {
  if (!overlay) return;
  const again = Object.keys(overlay.written).filter((id) => (overlay.passes[id]?.now ?? 1) > 1);
  const passes = Object.fromEntries(again.map((id) => [id, { now: 2, of: null, word: "plan" as const }]));
  return { steps: {}, passes, written: overlay.written };
}

function BoxShape(props: {
  box: Box | undefined;
  overlay: Overlay | undefined;
  selected: boolean;
  tabStop: boolean;
  measure: Measure;
}) {
  // The last one there was: an element that is about to go still reads what it is about.
  const box = createMemo<Box>((last) => props.box ?? last!);
  // Compared by what they say: a new overlay with the same look for this step changes nothing here.
  const look = createMemo(() => lookOf(props.overlay, box().id), {
    equals: (a, b) => a?.status === b?.status && a?.line === b?.line && a?.answer === b?.answer,
  });
  const passes = createMemo(() => props.overlay?.passes[box().id], {
    equals: (a, b) => a?.now === b?.now && a?.of === b?.of && a?.word === b?.word,
  });
  const sentence = () => sentenceOf(box(), look(), passes());
  return (
    <Show when={isStep(box())} fallback={<Mark box={box()} />}>
      <g
        class={["drawing-box", `drawing-${box().shape}`, look()?.status, { written: box().written, folded: box().folded }]}
        role="button"
        tabindex={props.tabStop ? 0 : -1}
        data-step={box().id}
        aria-label={sentence()}
        aria-pressed={props.selected ? "true" : "false"}
        aria-expanded={box().foldable ? (box().folded ? "false" : "true") : undefined}
      >
        <title>{tooltipOf(box(), look(), passes())}</title>
        <rect
          class="ring"
          x={box().x - 5}
          y={box().y - 5}
          width={box().width + 10}
          height={box().height + 10}
          rx={box().shape === "question" ? box().height / 2 + 5 : 14}
        />
        <Show when={box().shape === "frame"} fallback={<StepOrQuestion box={box()} look={look()} measure={props.measure} />}>
          <Frame box={box()} look={look()} passes={passes()} measure={props.measure} />
        </Show>
      </g>
    </Show>
  );
}

type Look = ReturnType<typeof lookOf>;

function StepOrQuestion(props: { box: Box; look: Look; measure: Measure }) {
  const box = () => props.box;
  const isQuestion = () => box().shape === "question";
  const middle = () => box().y + box().height / 2;
  const sign = () => {
    const status = props.look?.status;
    if (isQuestion()) return status === "running" || status === "failed" || status === "handled" ? SIGNS[status] : "◆";
    if (box().written && (!status || status === "waiting")) return "◆";
    return status ? SIGNS[status] : "";
  };
  /** Without a run a step has no sign, and its name begins where the line below it does. */
  const start = () => box().x + (box().folded ? FOLD_ROOM : 0);
  const titleX = () => start() + (isQuestion() ? QUESTION_START : sign() ? STEP_START : 14);
  // What a run says may be of any length. The tooltip has all of it.
  const line = () => {
    const fitted = (text: string) => cut(text, lineRoom(box()), "note", props.measure);
    const whole = lineOf(box(), props.look);
    // Without its seconds a time that counts is still true, and most boxes have room for it.
    return props.look?.aloud && fitted(whole) !== whole ? fitted(whole.replace(/m \d\ds$/, "m")) : fitted(whole);
  };
  const answer = () => cut(props.look?.answer ?? "", ANSWER_ROOM, "answer", props.measure);
  const answerWidth = () => props.measure(answer(), "answer") + 24;
  return (
    <>
      <rect
        class="body"
        x={box().x}
        y={box().y}
        width={box().width}
        height={box().height}
        rx={isQuestion() ? box().height / 2 : 9}
      />
      <Show when={box().folded}>
        <path class="more" d={`M${box().x + 8} ${box().y + box().height - 4} h${box().width - 16}`} />
        <FoldMark x={box().x + 14} y={box().y + 21} folded />
      </Show>
      <Show when={sign()}>
        <text class="sign" x={start() + (isQuestion() ? 21 : 14)} y={isQuestion() ? middle() + 6 : box().y + 26}>
          {sign()}
        </text>
      </Show>
      <text class="title" x={titleX()} y={isQuestion() ? middle() - (line() ? 2 : -6) : box().y + (line() ? 26 : 36)}>
        {box().title}
      </text>
      <text class="line" x={box().x + (isQuestion() ? QUESTION_START : 14)} y={isQuestion() ? middle() + 17 : box().y + 47}>
        {line()}
      </text>
      <Show when={isQuestion() && answer()}>
        <rect
          class="answer"
          x={box().x + box().width - answerWidth() - 14}
          y={middle() - 15}
          width={answerWidth()}
          height="30"
          rx="15"
        />
        <text class="answer-text" x={box().x + box().width - 14 - answerWidth() / 2} y={middle() + 5.5}>
          {answer()}
        </text>
      </Show>
    </>
  );
}

/** ▾ or ▸ around the height `y`, drawn so that it is the same in every typeface. It takes clicks beside it too. */
function FoldMark(props: { x: number; y: number; folded?: boolean }) {
  const shape = () => (props.folded ? `M${props.x + 2} ${props.y - 5} v10 l7 -5 z` : `M${props.x} ${props.y - 3} h10 l-5 7 z`);
  return (
    <g class="drawing-fold">
      <rect class="inside" x={props.x - 6} y={props.y - 12} width="22" height="24" />
      <path d={shape()} />
    </g>
  );
}

function Frame(props: { box: Box; look: Look; passes: Overlay["passes"][StepId] | undefined; measure: Measure }) {
  const box = () => props.box;
  const goesRound = () => box().kind === "loop" || box().kind === "reflector";
  const sign = () => (goesRound() ? "⟳" : props.look ? SIGNS[props.look.status] : "");
  const titleX = () => box().x + (sign() ? HEAD_START : 22 + FOLD_ROOM);
  const note = () => (props.passes ? passNote(props.passes) : box().note);
  const noteX = () => titleX() + props.measure(box().title, "frame") + HEAD_GAP;
  const headEnd = () => noteX() + (note() ? props.measure(note(), "aside") : -HEAD_GAP) + 9;
  const marks = () => ((box().passes ?? 0) <= MOST_PASS_MARKS ? (box().passes ?? 0) : 0);
  const marksX = () => box().x + box().width - 22 - marks() * PASS_MARK;
  /** The border, open where the title and the marks are. */
  const border = () => {
    const { x, y, width, height } = box();
    const [right, bottom] = [x + width, y + height];
    const corner = (dx: number, dy: number) => `a11 11 0 0 1 ${dx} ${dy}`;
    const top = marks() ? `H${marksX() - 12} M${right - 14} ${y}` : "";
    const down = `H${right - 11} ${corner(11, 11)} V${bottom - 11} ${corner(-11, 11)} H${x + 11}`;
    return `M${headEnd()} ${y} ${top} ${down} ${corner(-11, -11)} V${y + 11} ${corner(11, -11)} H${x + 14}`;
  };
  return (
    <>
      <rect class="inside" x={box().x} y={box().y} width={box().width} height={box().height} rx="11" />
      <path class="body" d={border()} />
      <g class="drawing-head">
        <rect class="inside" x={box().x + 14} y={box().y - 12} width={headEnd() - box().x - 14} height="24" />
        <FoldMark x={box().x + 22} y={box().y} />
        <Show when={sign()}>
          <text class="sign" x={box().x + 22 + FOLD_ROOM} y={box().y + 6}>
            {sign()}
          </text>
        </Show>
        <text class="title" x={titleX()} y={box().y + 5.5}>
          {box().title}
        </text>
        <text class="aside" x={noteX()} y={box().y + 5.5}>
          {note()}
        </text>
      </g>
      <For each={Array.from({ length: marks() }, (_, pass) => pass)}>
        {(pass) => (
          <path
            class={["pass", { gone: pass < (props.passes?.now ?? 0) }]}
            d={`M${marksX() + pass * PASS_MARK} ${box().y + 6} h17 l-4 -11 h-17 z`}
          />
        )}
      </For>
    </>
  );
}

/** What isn't a step: the bars of a tree, the line before `finally`, the place for a model's steps. */
function Mark(props: { box: Box }) {
  const box = () => props.box;
  return (
    <g class={["drawing-mark", box().shape]} aria-hidden="true">
      <rect x={box().x} y={box().y} width={box().width} height={box().height} rx={box().shape === "place" ? 9 : 2} />
      <Show when={box().title}>
        <text x={box().x + box().width / 2} y={box().y + box().height / 2 + 5}>
          {box().title}
        </text>
      </Show>
    </g>
  );
}
