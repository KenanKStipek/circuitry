export type Point = { x: number; y: number };
export type Rect = Point & { width: number; height: number };

const RADIUS = 12;

/** The same way without points that change nothing. */
export function straightened(points: Point[]): Point[] {
  const kept: Point[] = [];
  for (const point of points) {
    const last = kept.at(-1);
    const before = kept.at(-2);
    if (last && last.x === point.x && last.y === point.y) continue;
    const goesOn = before && last && ((before.x === last.x && last.x === point.x) || (before.y === last.y && last.y === point.y));
    if (goesOn) kept.pop();
    kept.push(point);
  }
  return kept;
}

const toward = (from: Point, to: Point, by: number): Point => {
  const length = Math.hypot(to.x - from.x, to.y - from.y) || 1;
  return { x: from.x + ((to.x - from.x) * by) / length, y: from.y + ((to.y - from.y) * by) / length };
};

const at = (point: Point) => `${round(point.x)} ${round(point.y)}`;

/** Half pixels are fine enough, and keep the numbers short. */
export const round = (value: number) => Math.round(value * 2) / 2;

/**
 * The way as an SVG path, its corners rounded. `gap` is a piece left out of a level part, where a
 * label stands in the line.
 */
export function roundedPath(points: Point[], gap?: { from: number; to: number; y: number }): string {
  const [first, ...rest] = points;
  if (!first) return "";
  let path = `M${at(first)}`;
  let here = first;
  rest.forEach((corner, index) => {
    const next = rest[index + 1];
    const before = points[index]!;
    if (gap && before.y === gap.y && corner.y === gap.y) {
      const [near, far] = corner.x > here.x ? [gap.from, gap.to] : [gap.to, gap.from];
      path += ` L${at({ x: near, y: gap.y })} M${at({ x: far, y: gap.y })}`;
      here = { x: far, y: gap.y };
    }
    if (!next) {
      path += ` L${at(corner)}`;
      return;
    }
    const length = (a: Point, b: Point) => Math.hypot(b.x - a.x, b.y - a.y);
    const radius = Math.min(RADIUS, length(before, corner) / 2, length(corner, next) / 2);
    const end = toward(corner, next, radius);
    path += ` L${at(toward(corner, before, radius))} Q${at(corner)} ${at(end)}`;
    here = end;
  });
  return path;
}

/** The two strokes of an arrow at the end of the way. */
export function arrowHead(points: Point[]): string {
  const tip = points.at(-1);
  const before = points.at(-2);
  if (!tip || !before) return "";
  const back = toward(tip, before, 9);
  const level = tip.y === before.y;
  const side = (by: number): Point => (level ? { x: back.x, y: back.y + by } : { x: back.x + by, y: back.y });
  return `M${at(side(-6))} L${at(tip)} L${at(side(6))}`;
}
