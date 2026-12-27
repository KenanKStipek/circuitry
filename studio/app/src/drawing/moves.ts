import type { Box, Layout } from "./layout";
import type { StepId } from "./overlay";

export const isStep = ({ shape }: Box) => shape === "step" || shape === "question" || shape === "frame";

/** Per arrow key: how far `to` begins behind `from` in its direction, and how far it is to the side. */
const DIRECTIONS: Record<string, (from: Box, to: Box) => [ahead: number, aside: number]> = {
  ArrowRight: (from, to) => [to.x - (from.x + from.width), apart(from.y, from.height, to.y, to.height)],
  ArrowLeft: (from, to) => [from.x - (to.x + to.width), apart(from.y, from.height, to.y, to.height)],
  ArrowDown: (from, to) => [to.y - (from.y + from.height), apart(from.x, from.width, to.x, to.width)],
  ArrowUp: (from, to) => [from.y - (to.y + to.height), apart(from.x, from.width, to.x, to.width)],
};

/** How far two stretches are from each other; 0 if they overlap. */
const apart = (a: number, aLength: number, b: number, bLength: number) => Math.max(b - (a + aLength), a - (b + bLength), 0);

/**
 * The step that an arrow key leads to: along a wire in that direction, or to a neighbor in the same
 * frame. Where there is none, right and down go on to the next step, left and up back to the one
 * before, so that the end of a row leads to the next one.
 */
export function moveAlong({ boxes, wires }: Layout, from: StepId, key: string): StepId | undefined {
  const direction = DIRECTIONS[key];
  const here = boxes.find((box) => box.id === from);
  if (!direction || !here) return;
  const steps = boxes.filter((box) => isStep(box) && box.id !== from);
  const nearest = (candidates: Box[]) =>
    candidates
      .map((box) => ({ box, way: direction(here, box) }))
      .filter(({ way: [ahead] }) => ahead > -1)
      .sort((a, b) => a.way[0] + 3 * a.way[1] - (b.way[0] + 3 * b.way[1]))[0]?.box.id;

  const next = wires.filter((wire) => wire.from === from && wire.kind !== "again").map((wire) => wire.to);
  const before = wires.filter((wire) => wire.to === from && wire.kind !== "again").map((wire) => wire.from);
  const joined = steps.filter(({ id }) => next.includes(id) || before.includes(id));
  const onward = key === "ArrowRight" || key === "ArrowDown" ? next : before;
  return (
    nearest(joined) ??
    nearest(steps.filter((box) => box.within === here.within)) ??
    onward.find((id) => steps.some((box) => box.id === id))
  );
}

/** The first step in a frame. */
export const stepInto = ({ boxes }: Layout, id: StepId) => boxes.find((box) => box.within === id && isStep(box))?.id;

/** The frame around a step. */
export const stepOut = ({ boxes }: Layout, id: StepId) => boxes.find((box) => box.id === id)?.within ?? undefined;
