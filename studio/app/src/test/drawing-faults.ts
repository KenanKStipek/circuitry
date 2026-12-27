import type { Rect } from "../drawing/geometry";
import type { Box, Layout } from "../drawing/layout";

const overlap = (a: Rect, b: Rect) =>
  a.x < b.x + b.width - 0.5 && b.x < a.x + a.width - 0.5 && a.y < b.y + b.height - 0.5 && b.y < a.y + a.height - 0.5;

const inside = (a: Rect, b: Rect) =>
  a.x >= b.x && a.y >= b.y && a.x + a.width <= b.x + b.width && a.y + a.height <= b.y + b.height;

/** What is wrong in a drawing: a box on another, a wire through a box, something outside. */
export function faultsOf({ boxes, wires, labels, size }: Layout): string[] {
  const found: string[] = [];
  const byId = new Map(boxes.map((box) => [box.id, box]));
  const around = (box: Box): string[] => (box.within === null ? [] : [box.within, ...around(byId.get(box.within)!)]);
  const frames = new Map(boxes.map((box) => [box.id, new Set(around(box))]));
  const page = { x: 0, y: 0, ...size };

  if (byId.size !== boxes.length) found.push("two boxes have the same id");
  if (new Set(wires.map(({ id }) => id)).size !== wires.length) found.push("two wires have the same id");
  for (const [index, box] of boxes.entries()) {
    if (!inside(box, box.within === null ? page : byId.get(box.within)!)) found.push(`${box.id} is outside`);
    if (![box.x, box.y, box.width, box.height].every(Number.isFinite)) found.push(`${box.id} has no place`);
    for (const other of boxes.slice(index + 1)) {
      const oneHoldsTheOther = frames.get(box.id)!.has(other.id) || frames.get(other.id)!.has(box.id);
      if (!oneHoldsTheOther && overlap(box, other)) found.push(`${box.id} is on ${other.id}`);
    }
  }
  for (const wire of wires) {
    const [from, to] = [frames.get(wire.from), frames.get(wire.to)];
    if (!from || !to) {
      found.push(`${wire.id} goes nowhere`);
      continue;
    }
    wire.points.slice(1).forEach((end, index) => {
      const start = wire.points[index]!;
      if (start.x !== end.x && start.y !== end.y) found.push(`${wire.id} is slanted`);
      const piece = {
        x: Math.min(start.x, end.x),
        y: Math.min(start.y, end.y),
        width: Math.max(Math.abs(end.x - start.x), 1),
        height: Math.max(Math.abs(end.y - start.y), 1),
      };
      if (!inside(piece, page)) found.push(`${wire.id} is outside`);
      for (const box of boxes) {
        if (from.has(box.id) && to.has(box.id)) {
          if (!inside(piece, box)) found.push(`${wire.id} leaves ${box.id}`);
        } else if (overlap(piece, box)) found.push(`${wire.id} goes through ${box.id}`);
      }
    });
  }
  for (const wire of wires) {
    const frame = byId.get(wire.to);
    const tip = wire.points.at(-1)!;
    if (!frame?.open || tip.y > frame.y) continue;
    const at = tip.x - frame.x;
    if (at < frame.open.from - 1 || at > frame.open.to + 1) found.push(`${wire.id} is on a title`);
  }
  for (const label of labels) {
    const words = { x: label.x - label.width / 2, y: label.y - 11, width: label.width, height: 13 };
    for (const box of boxes)
      if (box.shape !== "frame" && overlap(words, box)) found.push(`"${label.text}" of ${label.of} is on ${box.id}`);
    if (!inside(words, page)) found.push(`"${label.text}" of ${label.of} is outside`);
  }
  return found;
}
