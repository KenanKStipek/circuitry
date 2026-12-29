import type { Box, Layout, Wire } from "./layout";
import type { Overlay, StepId, StepLook, StepStatus } from "./overlay";
import { passNote } from "./words";

/** Every status has a sign, a word and a color (drawing.css), never the color alone. */
export const SIGNS: Record<StepStatus, string> = {
  waiting: "·",
  running: "●",
  asks: "?",
  done: "✓",
  failed: "✗",
  handled: "✗",
  skipped: "·",
  "not-taken": "·",
  cancelled: "■",
};

export const STATUS_WORDS: Record<StepStatus, string> = {
  waiting: "not yet",
  running: "running",
  asks: "waits for you",
  done: "done",
  failed: "failed",
  handled: "failed, handled",
  skipped: "skipped",
  "not-taken": "not taken",
  cancelled: "cancelled",
};

const WAITING: StepLook = { status: "waiting" };

/** How a step is in the run. Without one, it has no look. */
export const lookOf = (overlay: Overlay | undefined, id: StepId): StepLook | undefined =>
  overlay && (overlay.steps[id] ?? WAITING);

/** The second line of a box: what the run says, or else what kind of step it is. */
export function lineOf(box: Box, look: StepLook | undefined): string {
  if (look?.line) return look.line;
  const own = box.shape === "question" || box.folded || !look || look.status === "waiting" || look.status === "done";
  return own ? box.note : STATUS_WORDS[look.status];
}

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

/** One sentence about a box, for its tooltip and for a screen reader. */
export function sentenceOf(box: Box, look: StepLook | undefined, passes: Overlay["passes"][StepId] | undefined): string {
  const words = box.full ?? [box.title, box.note].filter(Boolean).join(" · ");
  const parts = [words];
  if (box.written) parts.push("written by the model");
  if (passes) parts.push(passNote(passes));
  const line = look?.aloud ?? look?.line;
  if (look) parts.push(line ? `${STATUS_WORDS[look.status]}, ${line}` : STATUS_WORDS[look.status]);
  if (look?.answer) parts.push(`the answer is ${look.answer}`);
  const [first, ...rest] = parts;
  return [first!, ...rest.map(capital)].join(". ") + (/[.?!…]$/.test(parts.at(-1)!) ? "" : ".");
}

/** The sentence for the tooltip: of a question it has all that is asked. */
export const tooltipOf = (box: Box, ...run: [StepLook | undefined, Overlay["passes"][StepId] | undefined]): string =>
  sentenceOf(box.asks ? { ...box, full: `${box.asks} · ${box.note}` } : box, ...run);

const isReached = (look: StepLook | undefined) =>
  look !== undefined && look.status !== "waiting" && look.status !== "not-taken" && look.status !== "skipped";

/** Whether the run has gone along this wire. */
export function wasGone(wire: Wire, { wires }: Layout, box: (id: StepId) => Box | undefined, overlay: Overlay): boolean {
  const reached = (id: StepId) => isReached(overlay.steps[id]);
  // The way past an empty branch leads to where the other branch does too.
  const others = wires.filter((other) => other.from === wire.from && other !== wire);
  const intoBranch = ({ from, to }: Wire) => to.startsWith(`${from}.`);
  if (!intoBranch(wire) && others.some((other) => intoBranch(other) && reached(other.to))) return false;
  if (wire.kind === "again") {
    const { now, of } = overlay.passes[box(wire.from)?.within ?? ""] ?? { now: 1, of: null };
    const status = overlay.steps[wire.from]?.status;
    if (now > 1) return status !== "not-taken";
    // A loop that asks first goes back to ask after each pass but the last that it can make.
    return wire.to.endsWith(".while") && (status === "done" || status === "handled") && now !== of;
  }
  if (box(wire.to)?.shape === "bar") return reached(wire.from) && overlay.steps[wire.from]!.status !== "running";
  const from = box(wire.from)?.shape;
  return reached(wire.to) && (from === "bar" || from === "line" || reached(wire.from));
}
