import type { Condition, Outline, Step } from "../core/core";
import {
  blockRight,
  Canvas,
  EMPTY,
  GAP_Y,
  LANE,
  middle,
  MOST_GROWTH,
  put,
  Rows,
  TIP,
  waysOf,
  widened,
  type Block,
  type Box,
  type Exit,
  type Label,
  type Layout,
  type Range,
  type Wire,
} from "./blocks";
import {
  FOLD_ROOM,
  HEAD_END,
  HEAD_GAP,
  HEAD_START,
  HEAD_WIDEST,
  lineRoom,
  marksWidth,
  QUESTION_END,
  QUESTION_START,
  QUESTION_WIDEST,
  STEP_START,
  textRoom,
  titleStyle,
} from "./box-words";
import { arrowHead, round, roundedPath, straightened, type Point, type Rect } from "./geometry";
import { cut, type Measure } from "./measure";
import type { Overlay, StepId, WrittenStep } from "./overlay";
import {
  asksFirst,
  countSteps,
  foldedNote,
  frameNote,
  isContainer,
  mostPasses,
  noteOf,
  questionOf,
  titleOf,
  wholeQuestion,
} from "./words";

export type { Box, Label, Layout, Wire } from "./blocks";

export type LayoutOptions = {
  measure: Measure;
  /** Frames that a person folded (`true`) or unfolded (`false`). Others are folded below three levels. */
  folded?: Readonly<Record<StepId, boolean>>;
};

const STEP_HEIGHT = 62;
const QUESTION_HEIGHT = 66;
/** A step is only narrower than this where there is no room for it. */
const LEAST_STEP = 150;
/** Room for `no` between a question and what is beside it. */
const GAP_NO = 72;
/** Between the steps that a model wrote. */
const GAP_WRITTEN = 28;
/** Around the steps in a frame. */
const FRAME_PAD = 28;
const FRAME_TOP = 32;
const FRAME_BOTTOM = 28;
/** Below the steps in a frame, for the way back. */
const BACK_LANE = 42;
const BACK_BOTTOM = 68;
/** Where a wire comes to a frame from the left. */
const FRAME_ENTRY = 31;
const BAR = 5;
const BAR_GAP = 34;
const STACK_GAP = 22;
/** Narrower than this nothing is laid out: the drawing is then wider than its pane. */
const NARROWEST = 170;
/** Frames deeper than this start folded. */
const UNFOLDED_LEVELS = 3;
/** Around the whole drawing: the ring of a selected step is outside its box. */
const MARGIN = 10;
const MARGIN_TOP = 14;

/** In a list: a step, or what else stands in a row like one. */
type Item = { step: Step } | { block: () => Block };

type ListOptions = {
  /** Something comes after the list. */
  goesOn: boolean;
  /** The document's own steps, or a branch's: a frame has a row to itself. */
  phases: boolean;
  /** Steps may get wider where a row has room left. */
  grow: boolean;
};

class Drawer {
  constructor(
    private readonly overlay: Overlay | undefined,
    private readonly measure: Measure,
    private readonly folded: Readonly<Record<StepId, boolean>>,
  ) {}

  document(outline: Outline, width: number): Layout {
    const own = outline.steps.filter((step) => step.branch !== "finally");
    const last = outline.steps.filter((step) => step.branch === "finally");
    const inside = this.stepsAndFinally(own, last, outline.flow === "tree", "", width, 0, true);
    const { boxes, wires, labels, ...size } = put(inside, MARGIN, MARGIN_TOP);
    return {
      boxes: boxes.map((box) => this.withFittingText(box)),
      wires: wires.map((wire) => this.finished(wire, wires, labels)),
      labels,
      size: { width: Math.max(width, size.width) + 2 * MARGIN, height: size.height + MARGIN_TOP + MARGIN },
    };
  }

  private finished(wire: Wire, wires: Wire[], labels: Label[]): Wire {
    const points = straightened(wire.points).map(({ x, y }) => ({ x: round(x), y: round(y) }));
    return { ...wire, points, path: roundedPath(points, this.gapForWord(wire, points, wires, labels)), head: arrowHead(points) };
  }

  /** The word in a way back stands in its line, and in that of every other way back to the same step. */
  private gapForWord(wire: Wire, points: Point[], wires: Wire[], labels: Label[]) {
    if (wire.kind !== "again") return;
    const ids = wires.filter(({ kind, to }) => kind === "again" && to === wire.to).map(({ id }) => id);
    const word = labels.find((label) => ids.includes(label.of));
    if (!word) return;
    const half = word.width / 2 + 12;
    const [from, to] = [word.x - half, word.x + half];
    const level = points.find((end, index) => {
      const start = points[index - 1];
      if (!start || start.y !== end.y || Math.abs(end.y - (word.y - 5)) >= 1) return false;
      return Math.min(start.x, end.x) <= from && Math.max(start.x, end.x) >= to;
    });
    return level && { from, to, y: level.y };
  }

  /** Cuts what doesn't fit into the box. */
  private withFittingText(box: Box): Box {
    const placed = { ...box, x: round(box.x), y: round(box.y), width: round(box.width), height: round(box.height) };
    if (box.shape !== "step" && box.shape !== "question" && box.shape !== "frame") return placed;
    const room = textRoom(box);
    const full = () => box.full ?? [box.title, box.note].filter(Boolean).join(" · ");
    if (box.shape === "frame") {
      const forNote = Math.min(this.measure(box.note, "aside"), HEAD_WIDEST) + HEAD_GAP;
      const title = cut(box.title, Math.min(Math.max(room * 0.6, room - forNote), HEAD_WIDEST), "frame", this.measure);
      const left = room - HEAD_GAP - this.measure(title, "frame");
      const note = cut(box.note, Math.min(left, HEAD_WIDEST), "aside", this.measure);
      if (title === box.title && note === box.note) return placed;
      return { ...placed, title, note, full: full() };
    }
    const isExpression = box.shape === "question" && !box.title.endsWith("?");
    const title = cut(box.title, room, titleStyle(box), this.measure, isExpression);
    const note = cut(box.note, lineRoom(box), "note", this.measure);
    const wasCut = title !== box.title || note !== box.note;
    return { ...placed, title, note, ...(wasCut && { full: full() }) };
  }

  // ---- Boxes

  private box(box: Omit<Box, "x" | "y" | "within">): Block {
    const { height, id } = box;
    // Whole pixels, so that what was measured to fit does.
    const width = Math.ceil(box.width);
    const isFrame = box.shape === "frame";
    const y = isFrame ? FRAME_ENTRY : height / 2;
    // A frame's title and marks are in its upper border. The arrow comes between them.
    const corner = box.shape === "question" ? height / 2 : isFrame ? 33 : 16;
    const lower = { from: corner, to: width - corner };
    const free = isFrame ? this.freeBorder(box) : lower;
    return {
      width,
      height,
      boxes: [{ ...box, width, x: 0, y: 0, within: null, ...(isFrame && { open: { from: free.from, to: free.to } }) }],
      wires: [],
      labels: [],
      entry: id,
      entryY: y,
      entryTop: 0,
      entrySlide: free.to < free.from ? { from: width / 2, to: width / 2 } : free,
      exits: [
        {
          from: id,
          kind: "next",
          right: [{ x: width, y }],
          down: [{ x: width / 2, y: height }],
          slide: lower,
        },
      ],
      single: !isFrame,
      oneRow: true,
      openBelow: true,
    };
  }

  private freeBorder(box: Omit<Box, "x" | "y" | "within">): Range {
    const words = Math.min(textRoom(box), this.headWidth(box));
    return { from: HEAD_START + words + 20, to: box.width - 26 - marksWidth(box), wide: true };
  }

  /** A frame's title and note. A run says other words there (`pass 2 of 5`), and nothing may move for that. */
  private headWidth(box: Pick<Box, "title" | "note" | "kind">): number {
    const inRun = box.kind === "loop" || box.kind === "reflector" ? this.measure("pass 888 of 888", "aside") : 0;
    const note = Math.max(this.measure(box.note, "aside"), inRun);
    return Math.min(this.measure(box.title, "frame"), HEAD_WIDEST) + HEAD_GAP + Math.min(note, HEAD_WIDEST);
  }

  private step(step: Step, width: number, more: Partial<Box> = {}): Block {
    const box = {
      id: step.document_path,
      shape: "step" as const,
      kind: step.kind,
      title: titleOf(step),
      note: noteOf(step),
      ...more,
      height: STEP_HEIGHT,
    };
    const start = STEP_START + (box.folded ? FOLD_ROOM : 0);
    const needs = Math.max(
      start + this.measure(box.title, titleStyle(box)) + 16,
      28 + this.measure(box.note, "note"),
      LEAST_STEP,
    );
    return this.box({ ...box, width: Math.max(Math.min(needs, 240, width), 120) });
  }

  private question(id: StepId, kind: string, title: string, note: string, width: number): Block {
    const words = Math.max(this.measure(title, "question"), this.measure(note, "note"));
    const most = Math.max(Math.min(QUESTION_WIDEST, width), NARROWEST);
    const needs = Math.min(Math.max(QUESTION_START + words + QUESTION_END, 236), most);
    return this.box({ id, shape: "question", kind, title, note, width: needs, height: QUESTION_HEIGHT });
  }

  private asked(id: StepId, kind: string, condition: Condition | null, note: string, width: number): Block {
    const title = questionOf(condition);
    const whole = wholeQuestion(condition);
    const block = this.question(id, kind, title, note, width);
    if (whole === title) return block;
    const more = condition?.mode === "cel" ? { full: `${whole} · ${note}` } : { asks: whole };
    return { ...block, boxes: block.boxes.map((box) => ({ ...box, ...more })) };
  }

  private ifQuestion(step: Step, width: number): Block {
    const note = step.name ? `${step.name.text} · if` : "if";
    return this.asked(step.document_path, "if", step.condition, note, width);
  }

  // ---- Steps in rows

  private item(item: Item, width: number, level: number, phases: boolean): Block {
    if ("block" in item) return item.block();
    const { step } = item;
    return isContainer(step) ? this.frame(step, width, level, phases) : this.step(step, width);
  }

  private list(items: Item[], width: number, level: number, options: ListOptions): Block {
    width = Math.max(width, NARROWEST);
    const rows = new Rows(width, options.grow);
    items.forEach((item, index) => {
      const goesOn = options.goesOn || index < items.length - 1;
      if ("step" in item && item.step.kind === "if") {
        const small = this.smallIf(item.step, width, level, goesOn);
        if (small) rows.add(small, false);
        else this.wideIf(item.step, rows, width, level, goesOn);
        return;
      }
      const block = this.item(item, width, level, options.phases);
      rows.add(block, options.phases && !block.single && "step" in item);
    });
    return rows.finished();
  }

  private branches(step: Step) {
    const items = (branch: Step["branch"]) =>
      step.steps.filter((inner) => inner.branch === branch).map((inner) => ({ step: inner }));
    // An `if` with a mistake may have steps elsewhere. They are drawn too.
    const others = step.steps.filter(({ branch }) => branch !== "then" && branch !== "else").map((inner) => ({ step: inner }));
    return { onYes: [...items("then"), ...others], onNo: items("else") };
  }

  /**
   * An `if` that stands in a row like any other step, for its branches hold no more than a step or
   * two: `then` below the question, `else` beside it, and both ways meet again at the right.
   */
  private smallIf(step: Step, width: number, level: number, goesOn: boolean): Block | null {
    const { onYes, onNo } = this.branches(step);
    if (!holdsLittle(step)) return null;
    const lane = goesOn ? LANE : 0;
    const question = this.ifQuestion(step, Math.min(width - lane, 330));
    const inRow = { goesOn, phases: false, grow: false };
    const beside = question.width + GAP_NO;
    const no = onNo.length ? this.list(onNo, width - lane - beside, level, inRow) : null;
    const yes = onYes.length ? this.list(onYes, width - lane, level, inRow) : null;
    if ((yes && !yes.oneRow) || (no && !no.oneRow)) return null;

    const all = new Canvas();
    const y = no ? Math.max(question.entryY, no.entryY) : question.entryY;
    const asked = all.put(question, 0, y - question.entryY);
    const refused = no && all.put(no, beside, y - no.entryY);
    const yesX = yes ? Math.max(0, middle(asked.entrySlide) - middle(yes.entrySlide)) : 0;
    const right = Math.max(refused ? beside + no!.width : question.width, yes ? yesX + yes.width : 0) + lane;
    if (right > width) return null;
    // Below the question, beside what is lower than the row under `else`: only if no wire has to pass that.
    const under = no && (goesOn || yesX + (yes?.width ?? 0) + 24 > beside) ? all.height : asked.exits[0]!.down[0]!.y;
    const answered = yes && all.put(yes, yesX, under + GAP_Y);

    const [below] = asked.exits;
    const yesWay = { ...below!, kind: "yes" as const };
    if (answered) this.yesWire(all, step, yesWay, answered, under);
    const laneX = right - LANE / 2;
    const bottom = answered ? all.height : all.height + 24;
    const across = { x: right, y };
    const exits: Exit[] = [];
    if (answered)
      for (const exit of answered.exits) {
        const { y: from } = exit.right.at(-1)!;
        exits.push({ ...exit, right: [...exit.right, { x: laneX, y: from }, { x: laneX, y }, across] });
      }
    else {
      const start = { x: middle(asked.entrySlide), y: asked.exits[0]!.down[0]!.y };
      const turn = { x: start.x, y: bottom };
      const back = [{ x: laneX, y: bottom }, { x: laneX, y }, across];
      exits.push({ ...yesWay, right: [start, turn, ...back], down: [start, turn] });
    }
    const noExits = refused ? refused.exits : [{ from: step.document_path, kind: "no" as const, right: asked.exits[0]!.right }];
    for (const exit of noExits) {
      const { y: from } = exit.right.at(-1)!;
      const down = [...exit.right, { x: laneX, y: from }, { x: laneX, y: bottom }];
      exits.push({ from: exit.from, kind: exit.kind, right: [...exit.right, across], down });
    }
    if (refused) all.connect({ from: step.document_path, kind: "no" }, asked.exits[0]!.right, refused);
    if (goesOn || refused) this.noWord(all, step, asked);
    all.width = right;
    if (goesOn) all.height = bottom;
    return all.block({ ...waysOf(asked), exits: goesOn ? exits : [], single: false, openBelow: false });
  }

  /** From the question down to `then`, over the room that begins at `under`. */
  private yesWire(all: Canvas, step: Step, way: Exit, to: Block, under: number) {
    const { points } = all.join([way], to, under + GAP_Y / 2)!;
    const width = this.measure("yes", "label");
    const x = points[0]!.x + 10 + width / 2;
    all.labels.push({ text: "yes", kind: "yes", of: step.document_path, width, x, y: under + 23 });
  }

  /** Above the line beside the question. */
  private noWord(all: Canvas, step: Step, asked: Block) {
    const { x, y } = asked.exits[0]!.right[0]!;
    all.labels.push({ text: "no", kind: "no", of: step.document_path, width: this.measure("no", "label"), x: x + 20, y: y - 9 });
  }

  /**
   * Any other `if`: `then` goes on below, over the whole width. `else` stands beside the question
   * if there is room, or else below `then`. A wire that has to pass one of them has a lane.
   */
  private wideIf(step: Step, rows: Rows, width: number, level: number, goesOn: boolean) {
    const { onYes, onNo } = this.branches(step);
    const id = step.document_path;
    const lane = goesOn ? LANE : 0;
    const question = this.ifQuestion(step, width - LANE);
    // One with little in it didn't fit in a row before this. One with much is laid out only once, or
    // the time would double with each `else` in an `else`.
    const isTried =
      onNo.length > 0 && !holdsLittle(step) && countSteps(step.steps.filter(({ branch }) => branch === "else")) <= 8;
    const beside = (x: number) => {
      const room = width - lane - x - question.width - GAP_NO;
      if (!isTried || room < NARROWEST) return null;
      const block = this.list(onNo, room, level, { goesOn, phases: false, grow: false });
      return block.width <= room && block.height <= 2 * STEP_HEIGHT + GAP_Y + 40 ? block : null;
    };
    const start = rows.nextX(question.width + LANE);
    let no = beside(start);
    if (!no && start > 0 && onNo.length) {
      no = beside(0);
      if (no) rows.close();
    }
    const asked = rows.addAsked(question, no && { block: no, gap: GAP_NO });
    const all = rows.canvas;
    const under = all.height;
    const stacked = onNo.length > 0 && !no;
    const rightLane = stacked || goesOn ? LANE : 0;
    const options = { phases: true, grow: true, goesOn };

    const yes = onYes.length ? all.put(this.list(onYes, width - rightLane, level, options), 0, under + GAP_Y) : null;
    const yesWay = { ...asked.question.exits[0]!, kind: "yes" as const };
    if (yes) this.yesWire(all, step, yesWay, yes, under);
    if (goesOn || onNo.length) this.noWord(all, step, asked.question);

    const right = asked.question.exits[0]!.right;
    const { x: askedRight, y: noY } = right[0]!;
    // Right of all that the way for no passes.
    const besideAll = Math.max(askedRight, ...[asked.no, yes].map((block) => (block ? blockRight(block) : 0)));
    const laneX = besideAll + LANE / 2;
    if (rightLane) all.width = Math.max(all.width, besideAll + LANE);
    if (!stacked) {
      if (asked.no) all.connect({ from: id, kind: "no" }, right, asked.no);
      if (!yes && goesOn) all.height += 24;
      const bottom = all.height;
      // Without a `then` it goes on below what is beside the question.
      const start = { x: middle(asked.question.entrySlide), y: yesWay.down[0]!.y };
      const below = [start, { x: start.x, y: bottom }];
      const noExits = asked.no ? asked.no.exits : [{ from: id, kind: "no" as const, right }];
      rows.leave([
        ...(yes ? yes.exits : [{ from: id, kind: yesWay.kind, down: below, right: below }]),
        ...noExits.map((exit) => {
          const { y } = exit.right.at(-1)!;
          const down = [...exit.right, { x: laneX, y }, { x: laneX, y: bottom }];
          return { from: exit.from, kind: exit.kind, right: exit.right, down };
        }),
      ]);
      return;
    }

    const yesBottom = all.height;
    const top = yesBottom + GAP_Y + 24;
    const leftLane = goesOn ? LANE : 0;
    const block = this.list(onNo, width - leftLane, level, options);
    const refused = all.put(block, leftLane, top);
    const tip = { x: middle(refused.entrySlide), y: refused.entryTop - TIP };
    const turn = top - 26;
    const way = [...right, { x: laneX, y: noY }, { x: laneX, y: turn }, { x: tip.x, y: turn }, tip];
    all.wire({ from: id, kind: "no" }, way, refused.entry);
    if (!goesOn) return rows.leave([]);
    all.height += 26;
    const bottom = all.height;
    const passing = (yes ? yes.exits : [yesWay]).map((exit) => {
      const start = exit.down.at(-1)!;
      const y = yesBottom + 24;
      const down = [...exit.down, { x: start.x, y }, { x: LANE / 2, y }, { x: LANE / 2, y: bottom }];
      return { from: exit.from, kind: exit.kind, down, right: [...down, { x: width, y: bottom }] };
    });
    rows.leave([...passing, ...refused.exits]);
  }

  // ---- Frames

  private isFolded(step: Step, level: number): boolean {
    return this.folded[step.document_path] ?? level >= UNFOLDED_LEVELS;
  }

  private frame(step: Step, width: number, level: number, stretch: boolean): Block {
    const id = step.document_path;
    const hasPlace = step.kind === "reflector";
    if (!step.steps.length && !hasPlace) return this.step(step, width, step.kind === "use" ? {} : { note: foldedNote(step) });
    if (this.isFolded(step, level)) return this.step(step, width, { note: foldedNote(step), folded: true, foldable: true });

    const own = step.steps.filter(({ branch }) => branch !== "finally");
    const last = step.steps.filter(({ branch }) => branch === "finally");
    const room = width - 2 * FRAME_PAD;
    const inner = new Canvas();
    let bottom = FRAME_BOTTOM;
    if (step.kind === "loop") {
      const asks = step.condition?.field === "while" && !step.each;
      const items: Item[] = own.map((inside) => ({ step: inside }));
      const ask = `${id}.while`;
      const question = () => this.asked(ask, "while", step.condition, "while", room);
      const first = asks && own.length > 0 && asksFirst(step);
      const toBody = (block: Block) => ({ ...block, exits: block.exits.map((exit) => ({ ...exit, kind: "yes" as const })) });
      if (first) items.unshift({ block: () => toBody(question()) });
      else if (asks) items.push({ block: question });
      const body = inner.put(this.list(items, room, level + 1, { goesOn: first, phases: false, grow: stretch }), 0, 0);
      if (first) this.yesToBody(inner, ask);
      if (asks && own.length) {
        this.wayBack(inner, body, first ? "again" : "yes: again");
        bottom = BACK_BOTTOM;
      }
    } else if (step.kind === "reflector") {
      this.reflector(inner, step, own, room, level, stretch);
      bottom = BACK_BOTTOM;
    } else {
      const tree = step.kind === "dynamic" && step.flow === "tree";
      inner.put(this.stepsAndFinally(own, last, tree, id, room, level + 1, stretch), 0, 0);
    }

    const marks = mostPasses(step);
    const head: Pick<Box, "id" | "shape" | "kind" | "title" | "note" | "foldable" | "passes"> = {
      id,
      shape: "frame",
      kind: step.kind,
      title: titleOf(step),
      note: frameNote(step),
      foldable: true,
      ...(marks !== null && { passes: marks }),
    };
    const words = HEAD_START + this.headWidth(head) + HEAD_END + marksWidth(head);
    const needs = Math.max(inner.width + 2 * FRAME_PAD, Math.min(words, width));
    const height = FRAME_TOP + inner.height + bottom;
    const wide = stretch ? Math.max(needs, width) : needs;
    // Marks only stand where a title still has room beside them.
    if (wide < HEAD_START + 120 + HEAD_END + marksWidth(head)) delete head.passes;
    const frame = this.box({ ...head, width: wide, height });
    const inside = put(inner.block(EMPTY), FRAME_PAD, FRAME_TOP);
    return {
      ...frame,
      boxes: [...frame.boxes, ...inside.boxes.map((box) => ({ ...box, within: box.within ?? id }))],
      wires: inside.wires,
      labels: inside.labels,
    };
  }

  /** The word at the way from a loop's question to its first step: beside it, or in the next row. */
  private yesToBody(inner: Canvas, ask: StepId) {
    const [start, next] = inner.wires.find((wire) => wire.from === ask)!.points;
    const width = this.measure("yes", "label");
    const beside = start!.y === next!.y;
    const at = beside ? { x: start!.x + 20, y: start!.y - 9 } : { x: start!.x + 10 + width / 2, y: start!.y + 23 };
    inner.labels.push({ text: "yes", kind: "yes", of: ask, width, ...at });
  }

  /**
   * The ways back from a frame's last step to its first: below the row, or beside the rows if
   * there are several. An `if` at the end has a way from each of its branches.
   */
  private wayBack(inner: Canvas, body: Block, text: string) {
    const first = inner.boxes.find((box) => box.id === body.entry)!;
    const lane = inner.height + BACK_LANE;
    const end = body.openBelow
      ? [
          { x: first.x + first.width / 2, y: lane },
          { x: first.x + first.width / 2, y: first.y + first.height + TIP },
        ]
      : [
          { x: -FRAME_PAD / 2 - 3, y: lane },
          { x: -FRAME_PAD / 2 - 3, y: body.entryY },
          { x: -TIP, y: body.entryY },
        ];
    const wires = body.exits.map(({ from, kind, down }) => {
      const wire = inner.wire({ from, kind: "again" }, [...down, { x: down.at(-1)!.x, y: lane }, ...end], first.id);
      if (kind !== "next") wire.id = `${from} ${kind} again ${first.id}`;
      return wire;
    });
    if (!text) return;
    // In the longest piece between two ways that come down.
    const xs = [end[0]!.x, ...body.exits.map(({ down }) => down.at(-1)!.x)].sort((a, b) => a - b);
    const pieces = xs.slice(1).map((x, index) => ({ from: xs[index]!, to: x }));
    const longest = pieces.reduce((a, b) => (b.to - b.from > a.to - a.from ? b : a));
    const width = this.measure(text, "label");
    inner.labels.push({ text, kind: "again", of: wires[0]!.id, width, x: middle(longest), y: lane + 5 });
  }

  /** The steps that plan, `What comes next?`, and what the model writes: a place for it, or the steps. */
  private reflector(inner: Canvas, step: Step, own: Step[], room: number, level: number, stretch: boolean) {
    const id = step.document_path;
    const written = this.overlay?.written[id] ?? [];
    // The last prompt is the question. A step of another kind stands before it as what it is.
    const last = own.at(-1);
    const asking = last?.kind === "prompt" ? last : undefined;
    const planning = asking?.document_path ?? `${id}.plan`;
    const items: Item[] = own.filter((inside) => inside !== asking).map((inside) => ({ step: inside }));
    const next = () => this.question(planning, "reflector", "What comes next?", "reflector", room);
    items.push({ block: next });
    if (written.length) {
      for (const one of written) items.push({ block: () => this.written(one, room) });
      const body = inner.put(this.list(items, room, level + 1, { goesOn: false, phases: false, grow: false }), 0, 0);
      if ((this.overlay?.passes[id]?.now ?? 1) > 1) this.wayBack(inner, body, "");
      const first = inner.boxes.find((box) => box.id === written[0]!.id)!;
      const text = "written by the model while it ran";
      const width = this.measure(text, "aside");
      const x = Math.max(Math.min(first.x, room - width), 0) + width / 2;
      inner.labels.push({ text, kind: "written", of: id, width, x, y: inner.height + BACK_LANE + 18 });
      inner.width = Math.max(inner.width, x + width / 2);
      return;
    }
    const plan = inner.put(this.list(items, room, level + 1, { goesOn: false, phases: false, grow: false }), 0, 0);
    const text = "the model writes these steps";
    const needs = this.measure(text, "aside") + 40;
    const question = inner.boxes.find((box) => box.id === planning)!;
    const x = question.x + question.width + 32;
    const fits = x + needs <= room;
    const place = fits ? { x, y: question.y + 2 } : { x: 0, y: plan.height + 24 };
    const width = Math.max(Math.min(stretch ? room - place.x : needs, room), 120);
    inner.box({
      id: `${id}.place`,
      shape: "place",
      kind: "place",
      title: text,
      note: "",
      within: null,
      ...place,
      width,
      height: STEP_HEIGHT,
    });
  }

  private written(one: WrittenStep, width: number): Block {
    const box = { id: one.id, shape: "step" as const, kind: one.kind, title: one.name, note: one.kind, written: true as const };
    const needs = Math.max(33 + this.measure(box.title, titleStyle(box)) + 14, 150);
    const block = this.box({ ...box, width: Math.min(needs, 240, Math.max(width, 120)), height: STEP_HEIGHT });
    return { ...block, gap: GAP_WRITTEN };
  }

  // ---- Side by side, and `finally`

  private stepsAndFinally(
    own: Step[],
    last: Step[],
    tree: boolean,
    id: StepId,
    width: number,
    level: number,
    stretch: boolean,
  ): Block {
    const all = new Canvas();
    const items = own.map((step) => ({ step }));
    const options = { goesOn: false, phases: level === 0, grow: stretch };
    if (own.length) all.put(tree ? this.tree(own, id, width, level, stretch) : this.list(items, width, level, options), 0, 0);
    if (last.length) {
      const y = own.length ? all.height + 30 : 0;
      const line = `${id}.finally`;
      const box = { id: line, shape: "line" as const, kind: id ? "dynamic" : "document", title: "", note: "", within: null };
      all.box({ ...box, x: 0, y, width: Math.max(all.width, Math.min(width, 240)), height: 1 });
      const steps = last.map((step) => ({ step }));
      const block = all.put(this.list(steps, width, level, options), 0, y + 1 + GAP_Y - 8);
      const x = middle(block.entrySlide);
      all.wire(
        { from: line, kind: "next" },
        [
          { x, y: y + 1 },
          { x, y: block.entryTop - TIP },
        ],
        block.entry,
      );
      const text = "always, at the end";
      const wide = this.measure(text, "label");
      all.labels.push({ text, kind: "finally", of: line, width: wide, x: x + 12 + wide / 2, y: y + 24 });
      all.width = Math.max(all.width, x + 12 + wide);
      const drawn = all.boxes.find((other) => other.id === line)!;
      drawn.width = all.width;
    }
    return all.block(EMPTY);
  }

  /** Steps beside each other are at least this wide. */
  private leastBeside(steps: Step[], level: number): number {
    return steps.reduce((sum, step) => sum + this.leastWidth(step, level) + STACK_GAP, -STACK_GAP);
  }

  private leastWidth(step: Step, level: number): number {
    const isFrame = isContainer(step) && step.steps.length > 0 && !this.isFolded(step, level);
    if (!isFrame) return LEAST_STEP;
    const isTree = step.kind === "dynamic" && step.flow === "tree";
    const own = step.steps.filter(({ branch }) => branch !== "finally");
    const inside = isTree ? this.leastBeside(own, level + 1) : Math.max(...own.map((inner) => this.leastWidth(inner, level + 1)));
    return 2 * FRAME_PAD + Math.max(inside, LEAST_STEP);
  }

  /** Between two bars: beside each other, or in rows of their own if that is too wide. */
  private tree(own: Step[], id: StepId, width: number, level: number, stretch: boolean): Block {
    const all = new Canvas();
    const options = { goesOn: true, phases: false, grow: false };
    const branches = (room: number) => own.map((step) => this.list([{ step }], room, level, options));
    const bar = (name: string, rect: Rect) =>
      all.box({
        ...rect,
        id: `${id}.${name}`,
        shape: "bar",
        kind: id ? "dynamic" : "document",
        title: "",
        note: "",
        within: null,
      });

    // Not even tried where it can't fit, or the work would double with every tree in a tree.
    let columns = this.leastBeside(own, level) <= width ? branches(width) : [];
    const free = columns.length ? width - columns.reduce((sum, { width }) => sum + width + STACK_GAP, -STACK_GAP) : -1;
    if (free >= 0) {
      const extra = stretch && columns.every((block) => block.single) ? Math.min(MOST_GROWTH, free / columns.length) : 0;
      if (extra) columns = columns.map((block) => widened(block, extra));
      let x = 0;
      const placed = columns.map((block) => {
        const at = all.put(block, x, BAR + BAR_GAP);
        x += block.width + STACK_GAP;
        return at;
      });
      const bottom = all.height + BAR_GAP - 6;
      for (const block of placed) {
        const from = middle(block.entrySlide);
        all.wire(
          { from: `${id}.start`, kind: "next" },
          [
            { x: from, y: BAR },
            { x: from, y: block.entryTop - TIP },
          ],
          block.entry,
        );
        for (const exit of block.exits) all.wire(exit, [...exit.down, { x: exit.down.at(-1)!.x, y: bottom }], `${id}.end`);
      }
      const right = all.width;
      bar("start", { x: 0, y: 0, width: right, height: BAR });
      bar("end", { x: 0, y: bottom, width: right, height: BAR });
      return all.block(EMPTY);
    }

    const room = width - 2 * (BAR + BAR_GAP);
    let y = 0;
    const placed = branches(room).map((block) => {
      const at = all.put(block, BAR + BAR_GAP, y);
      y += block.height + STACK_GAP;
      return at;
    });
    const right = all.width + BAR_GAP - 6;
    for (const block of placed) {
      const start = { x: BAR, y: block.entryY };
      all.wire({ from: `${id}.start`, kind: "next" }, [start, { x: BAR + BAR_GAP - TIP, y: block.entryY }], block.entry);
      for (const exit of block.exits) all.wire(exit, [...exit.right, { x: right, y: exit.right.at(-1)!.y }], `${id}.end`);
    }
    const height = all.height;
    bar("start", { x: 0, y: 0, width: BAR, height });
    bar("end", { x: right, y: 0, width: BAR, height });
    return all.block(EMPTY);
  }
}

/** Whether an `if` has only a step or two on each side, and none that contains others. */
function holdsLittle({ steps }: Step): boolean {
  if (countSteps(steps) > 12) return false;
  const otherwise = steps.filter(({ branch }) => branch === "else").length;
  if (otherwise > 2 || steps.length - otherwise > 2) return false;
  return steps.every((step) => (step.kind === "if" ? holdsLittle(step) : !isContainer(step)));
}

/**
 * Where everything in the drawing of a document is, `width` pixels wide if that is possible. The
 * steps of a chain go across in a row while they fit, and on in the next row. A step that contains
 * others is a frame around them. Wires stay in room that is kept free for them: between rows,
 * between the steps of a row, and in lanes beside what they pass. The same outline, width and
 * overlay always give the same drawing.
 */
export function layout(outline: Outline, overlay: Overlay | undefined, width: number, options: LayoutOptions): Layout {
  const drawer = new Drawer(overlay, options.measure, options.folded ?? {});
  return drawer.document(outline, Math.max(width - 2 * MARGIN, NARROWEST));
}
