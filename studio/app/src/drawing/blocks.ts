import type { Point, Rect } from "./geometry";
import type { StepId } from "./overlay";

/*
 * What the layout is put together from. Every part is laid out by itself, as a `Block` with its own
 * corner at 0, 0, and then put in its place in the part around it. A block knows how a wire comes to
 * it, from the left or from above, and how it is left, to the right or downward.
 */

export type Layout = { boxes: Box[]; wires: Wire[]; labels: Label[]; size: { width: number; height: number } };

export type Box = Rect & {
  /** The step's `document_path`. A loop's question has `.while` after it, and what isn't a step a name of its own. */
  id: StepId;
  /**
   * `bar` is where branches part or meet, `place` where a model will write steps, and `line` what
   * is above the steps of `finally`.
   */
  shape: "step" | "question" | "frame" | "bar" | "place" | "line";
  /** `document` for the document's own bars and line. */
  kind: string;
  /** Cut to fit. `full` has all of it, if it was cut. */
  title: string;
  full?: string;
  /** All that a question asks, if its title is only a part of that. */
  asks?: string;
  note: string;
  /** The frame it is in. */
  within: StepId | null;
  /** A frame that shows only how many steps are in it. */
  folded?: true;
  /** It can be folded and unfolded. */
  foldable?: true;
  /** A model wrote it into a reflector. */
  written?: true;
  /** How many passes a loop makes at most, or plans a reflector asks for. Only if there is room to show them. */
  passes?: number;
  /** Where a wire may come to a frame's upper border, between its title and its marks. */
  open?: Range;
};

export type Wire = {
  id: string;
  from: StepId;
  to: StepId;
  /** `yes` and `no` are an `if`'s two ways, `again` a loop's way back. */
  kind: "next" | "yes" | "no" | "again";
  points: Point[];
  path: string;
  head: string;
};

/** A word at a wire. `y` is its baseline, `x` its middle. */
export type Label = Point & { text: string; width: number; kind: Wire["kind"] | "written" | "finally"; of: string };

/** Between two steps in a row, and between two rows. */
const GAP_X = 52;
export const GAP_Y = 56;
/** Beside steps that a wire passes. */
export const LANE = 40;
/** An arrow's tip stays this far from the box. */
export const TIP = 3;
/** How much wider than it needs a step may get where a row has room left. */
export const MOST_GROWTH = 44;

/** `wide` is a frame's border: a wire that has to turn comes to the nearest place, not to the middle. */
export type Range = { from: number; to: number; wide?: true };
type Way = { from: StepId; kind: Wire["kind"] };
/**
 * A loose end: how the block is left. Both ways end at its edge. `slide` is where along a box's
 * lower side the way down may start.
 */
export type Exit = Way & { right: Point[]; down: Point[]; slide?: Range };

export type Block = {
  width: number;
  height: number;
  boxes: Box[];
  wires: Wire[];
  labels: Label[];
  /** The box that a wire comes to: from the left at `entryY`, or from above at `entryTop`. */
  entry: StepId;
  entryY: number;
  entryTop: number;
  entrySlide: Range;
  exits: Exit[];
  /** The only box, which may be made wider. */
  single: boolean;
  /** All in one row. */
  oneRow: boolean;
  /** How far it stands from the step before it, if not as far as others. */
  gap?: number;
  /** Nothing is below its first box. */
  openBelow: boolean;
};
/** What a block is beside its size and what is in it. */
type Ways = Omit<Block, "width" | "height" | "boxes" | "wires" | "labels">;

export const middle = ({ from, to }: Range) => (from + to) / 2;
const clamp = (value: number, { from, to }: Range) => Math.min(Math.max(value, from), Math.max(from, to));
const moved = (points: Point[], x: number, y: number) => points.map((point) => ({ x: point.x + x, y: point.y + y }));
const slid = (range: Range | undefined, x: number) => range && { ...range, from: range.from + x, to: range.to + x };

/** The block with its corner at `x`, `y`. */
export function put(block: Block, x: number, y: number): Block {
  return {
    ...block,
    boxes: block.boxes.map((box) => ({ ...box, x: box.x + x, y: box.y + y })),
    wires: block.wires.map((wire) => ({ ...wire, points: moved(wire.points, x, y) })),
    labels: block.labels.map((label) => ({ ...label, x: label.x + x, y: label.y + y })),
    entryY: block.entryY + y,
    entryTop: block.entryTop + y,
    entrySlide: slid(block.entrySlide, x)!,
    exits: block.exits.map((exit) => ({
      ...exit,
      right: moved(exit.right, x, y),
      down: moved(exit.down, x, y),
      slide: slid(exit.slide, x),
    })),
  };
}

/** What a block without a way in or out has there. */
export const EMPTY: Ways = {
  entry: "",
  entryY: 0,
  entryTop: 0,
  entrySlide: { from: 0, to: 0 },
  exits: [],
  single: false,
  oneRow: false,
  openBelow: false,
};

export const waysOf = ({ entry, entryY, entryTop, entrySlide, exits, single, oneRow, openBelow }: Block): Ways => ({
  entry,
  entryY,
  entryTop,
  entrySlide,
  exits,
  single,
  oneRow,
  openBelow,
});

export const blockRight = ({ boxes }: Block) => Math.max(...boxes.map((box) => box.x + box.width));

/** A block of one box, and that box, wider. */
export function widened(block: Block, by: number): Block {
  const [box] = block.boxes;
  const [exit] = block.exits;
  const width = block.width + by;
  return {
    ...block,
    width,
    boxes: [{ ...box!, width }],
    entrySlide: { from: block.entrySlide.from, to: block.entrySlide.to + by },
    exits: [
      {
        ...exit!,
        right: [{ x: width, y: block.entryY }],
        down: [{ x: width / 2, y: block.height }],
        slide: { from: exit!.slide!.from, to: exit!.slide!.to + by },
      },
    ],
  };
}

/** What has its place already, in a part's own coordinates. */
export class Canvas {
  width = 0;
  height = 0;
  boxes: Box[] = [];
  wires: Wire[] = [];
  labels: Label[] = [];

  put(block: Block, x: number, y: number): Block {
    const placed = put(block, x, y);
    this.boxes.push(...placed.boxes);
    this.wires.push(...placed.wires);
    this.labels.push(...placed.labels);
    this.width = Math.max(this.width, x + block.width);
    this.height = Math.max(this.height, y + block.height);
    return placed;
  }

  box(box: Box) {
    this.boxes.push(box);
    this.width = Math.max(this.width, box.x + box.width);
    this.height = Math.max(this.height, box.y + box.height);
  }

  wire(way: Way, points: Point[], to: StepId): Wire {
    const wire = { id: `${way.from} ${way.kind} ${to}`, from: way.from, to, kind: way.kind, points, path: "", head: "" };
    this.wires.push(wire);
    return wire;
  }

  /** From the left into the block, with a step up or down on the way if it isn't at the same height. */
  connect(way: Way, points: Point[], to: Block) {
    const end = points.at(-1)!;
    const tip = { x: this.boxes.find((box) => box.id === to.entry)!.x - TIP, y: to.entryY };
    const turn = tip.x - 22;
    this.wire(way, [...points, { x: turn, y: end.y }, { x: turn, y: tip.y }, tip], to.entry);
  }

  /** From above into the block, over the free room at `y`. Straight down where that is possible. */
  join(ways: Exit[], to: Block, y: number): Wire | undefined {
    const [main] = ways;
    if (!main) return;
    const x = main.slide ? straightDown(main.slide, to.entrySlide) : clamp(main.down.at(-1)!.x, to.entrySlide);
    for (const way of ways) {
      const straight = way.slide && x >= way.slide.from && x <= way.slide.to;
      const points = straight ? [{ x, y: way.down[0]!.y }] : way.down;
      const from = points.at(-1)!;
      this.wire(way, [...points, { x: from.x, y }, { x, y }, { x, y: to.entryTop - TIP }], to.entry);
    }
    return this.wires.at(-ways.length);
  }

  block(ways: Ways): Block {
    const { width, height, boxes, wires, labels } = this;
    return { ...ways, width, height, boxes, wires, labels };
  }
}

/** Where a wire goes straight down from one box to another, in the middle of the narrower one if it can. Or else, where it arrives. */
function straightDown(from: Range, to: Range): number {
  const both = { from: Math.max(from.from, to.from), to: Math.min(from.to, to.to) };
  if (both.from > both.to) return to.wide ? clamp(middle(from), to) : middle(to);
  return clamp(middle(from.to - from.from < to.to - to.from ? from : to), both);
}

/** Steps go across while they fit, and on in the next row. */
export class Rows {
  readonly canvas = new Canvas();
  private row: { block: Block; gap: number }[] = [];
  private loose: Exit[] = [];
  private first: Block | null = null;
  private rowsDone = 0;
  /** The row above was full: this one goes on from it, and keeps its steps' size. */
  private wrapped = false;

  constructor(
    private readonly width: number,
    private readonly grow: boolean,
  ) {}

  private get rowWidth() {
    return this.row.reduce((sum, { block, gap }) => sum + gap + block.width, 0);
  }

  /** Where a block of this width would begin. */
  nextX(width: number, gap = GAP_X): number {
    const x = this.row.length ? this.rowWidth + gap : 0;
    return x + width <= this.width ? x : 0;
  }

  add(block: Block, alone: boolean) {
    if (alone) this.close();
    else if (this.row.length && this.nextX(block.width, block.gap) === 0) {
      this.wrapped = true;
      this.close();
      this.wrapped = true;
    }
    this.row.push({ block, gap: this.row.length ? (block.gap ?? GAP_X) : 0 });
    if (alone) this.close();
  }

  /** The question of an `if` ends its row, with what is beside it. */
  addAsked(question: Block, no: { block: Block; gap: number } | null): { question: Block; no: Block | null } {
    if (this.row.length && this.nextX(question.width + LANE) === 0) this.close();
    this.row.push({ block: question, gap: this.row.length ? GAP_X : 0 });
    const placed = this.close(no, LANE)!;
    return { question: placed.row.at(-1)!, no: placed.no };
  }

  /** Puts the row in its place, with the wires to it and in it. `reserved` is kept free at its end. */
  close(aside?: { block: Block; gap: number } | null, reserved = 0) {
    if (!this.row.length) return null;
    const free = this.width - this.rowWidth - reserved - (aside ? aside.gap + aside.block.width : 0);
    const growing = this.row.filter(({ block }) => block.single);
    const extra = this.grow && !this.wrapped && growing.length ? Math.min(MOST_GROWTH, free / growing.length) : 0;
    const row =
      extra > 0 ? this.row.map((one) => (one.block.single ? { ...one, block: widened(one.block, extra) } : one)) : this.row;

    const top = this.rowsDone ? this.canvas.height + GAP_Y : 0;
    const level = Math.max(...[...row, ...(aside ? [aside] : [])].map(({ block }) => block.entryY));
    const between = this.canvas.height + GAP_Y / 2;
    let x = 0;
    const placed: Block[] = [];
    for (const { block, gap } of row) {
      x += gap;
      const at = this.canvas.put(block, x, top + level - block.entryY);
      x += block.width;
      const before = placed.at(-1);
      if (before) for (const exit of before.exits) this.canvas.connect(exit, exit.right, at);
      else this.canvas.join(this.loose, at, between);
      placed.push(at);
    }
    this.first ??= placed[0]!;
    this.loose = aside ? [] : placed.at(-1)!.exits;
    const no = aside ? this.canvas.put(aside.block, x + aside.gap, top + level - aside.block.entryY) : null;
    this.row = [];
    this.rowsDone++;
    this.wrapped = false;
    return { row: placed, no };
  }

  /** What an `if` over the whole width leaves for the next step. */
  leave(exits: Exit[]) {
    this.loose = exits;
    this.rowsDone++;
  }

  finished(): Block {
    const oneBlock = this.rowsDone === 0 && this.row.length === 1 && this.row[0]!.block.single;
    this.close();
    const { canvas, first } = this;
    if (!first) return canvas.block(EMPTY);
    // The ways that go on: to the right edge, and to the lower one.
    const exits = this.loose.map((exit) => ({
      ...exit,
      right: [...exit.right, { x: canvas.width, y: exit.right.at(-1)!.y }],
      down: [...exit.down, { x: exit.down.at(-1)!.x, y: canvas.height }],
    }));
    const oneRow = this.rowsDone === 1;
    return canvas.block({ ...waysOf(first), exits, single: oneBlock, oneRow, openBelow: oneRow && first.openBelow });
  }
}
