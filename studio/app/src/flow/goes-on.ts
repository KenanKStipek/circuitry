import type { EarlierLine, RunView } from "../core/core";
import { questionIn, several } from "../drawing/words";
import { spanOf } from "./lanes";
import type { Bar } from "../runs/on-document";

// What there is to say of a run that goes on in an earlier one.

type CameFrom = NonNullable<RunView["run"]["from"]>;

const BETWEEN = " › ";

/** `Pass 2`: the pass that it goes on in, or the step where it isn't in one. */
export const passOf = ({ place }: CameFrom): string =>
  place.includes(BETWEEN) ? place.split(BETWEEN)[0]!.replace(/^./, (first) => first.toUpperCase()) : place;

/** `fix › pass 2 › review`: the step with its loop, of all that is around it. */
export function placeWithLoop({ place }: CameFrom, names: string[]): string {
  const count = place.split(BETWEEN).length;
  return names.slice(-(count > 1 ? count + 1 : 1)).join(BETWEEN);
}

/** Something that came of the value: a question that was answered, a loop that went on, or steps that a model wrote. */
export type Since =
  | { id: string; kind: "decision"; question: string; answer: string }
  | { id: string; kind: "passes"; text: string }
  | { id: string; kind: "plan"; text: string };

/** What happened from the step on where the run began: the first answer after it, and the loops that went on since. */
export function sinceThen(view: RunView): Since[] {
  // What was reused has no time of its own in this run.
  const answers = view.decisions.flatMap((decision) =>
    decision.times.flatMap(({ at, answer }) => (at === null || decision.kind === "done" ? [] : [{ decision, at, answer }])),
  );
  const first = answers.toSorted((one, other) => one.at - other.at)[0];
  const since: Since[] = [];
  if (first) {
    const { id, name, question } = first.decision;
    since.push({ id, kind: "decision", question: questionIn(question ?? "") ?? name, answer: first.answer });
  }
  const isNew = (loop: string) =>
    view.steps.some(({ id, is_reused, started }) => id.startsWith(`${loop}.`) && !is_reused && started !== null);
  const loops = view.passes.filter(({ id, now }) => now > 0 && isNew(id));
  // A loop in another one has a line for each of its passes, which would be too much.
  const outer = loops.filter(({ id }) => !loops.some((other) => id.startsWith(`${other.id}.`)));
  for (const { id, now, of, word } of outer) {
    const name = view.steps.find((row) => row.id === id)?.name ?? "";
    since.push({ id, kind: "passes", text: `${name} · ${word} ${now}${of === null ? "" : ` of ${of}`}` });
    const plan = view.written.findLast(({ row, refused, steps }) => row === id && refused === null && steps.length > 0);
    if (plan) since.push({ id: plan.id, kind: "plan", text: `${several(plan.steps.length, "new step")}, checked` });
  }
  return since;
}

/** A bar of one of the two runs. */
export type RunBar = Bar;

/** The bars on as many lines as run side by side. */
export function linesOf(bars: RunBar[]): RunBar[][] {
  const lines: RunBar[][] = [];
  for (const bar of bars) {
    const free = lines.find((line) => (line.at(-1)!.end ?? Infinity) <= bar.start);
    if (free) free.push(bar);
    else lines.push([bar]);
  }
  return lines;
}

/** The steps that a model wrote in one go are one bar: `3 steps`. Only of the earlier run, for nobody goes to them. */
export function withPlansAsOne(timeline: Bar[]): RunBar[] {
  const all: (RunBar & { plan: string | null; count: number })[] = [];
  for (const bar of timeline) {
    const plan = /^(.*\.generated\.iter_\d+)\./.exec(bar.row)?.[1] ?? null;
    const last = all.at(-1);
    if (last && plan !== null && last.plan === plan) {
      last.count += 1;
      last.name = `${last.count} steps`;
      last.end = last.end === null || bar.end === null ? null : Math.max(last.end, bar.end);
      if (bar.status !== "done") last.status = bar.status;
    } else all.push({ ...bar, plan, count: 1 });
  }
  return all;
}

/** How much time is shown of both, when the new run is `now` milliseconds old. */
export function spanOfBoth({ timeline, parts_at }: EarlierLine, now: number, isGoing: boolean): number {
  const earlier = Math.max(0, ...timeline.map(({ start, end }) => end ?? start));
  // As long as it is within the other one's time, nothing moves.
  return Math.max(spanOf(earlier, false), parts_at + now > earlier ? spanOf(parts_at + now, isGoing) : 0);
}
