import type { Outline, RunView } from "../core/core";
import { questionOf } from "../drawing/words";
import { timeText } from "../runs/clock";
import type { Bar, StepRow } from "../runs/on-document";
import { stepAt } from "./places";

// The timeline: every call as a bar, to scale.

export type LaneBar = { bar: Bar; line: number; label: string };
/** The calls of one loop or other container, or of a step that isn't in one. What overlaps is on lines of its own. */
export type Lane = { id: string; name: string; bars: LaneBar[]; lines: number };

/** Those a bar isn't looked up in: they have no row in the outline. */
const isPass = ({ kind }: StepRow) => kind === "pass" || kind === "plan";

export function lanesOf(view: RunView, outline?: Outline): Lane[] {
  const rows = new Map(view.steps.map((row) => [row.id, row]));
  const around = (id: string): StepRow | undefined => {
    for (let at = id.lastIndexOf("."); at > 0; at = id.lastIndexOf(".", at - 1)) {
      const row = rows.get(id.slice(0, at));
      if (row && !isPass(row)) return row;
    }
    return undefined;
  };
  const lanes = new Map<string, Lane & { order: number; ends: number[] }>();
  const laneOf = (row: StepRow | undefined, name: string, id: string) => {
    const key = row?.step ?? row?.id ?? id;
    const known = lanes.get(key);
    if (known) return known;
    const lane = {
      id: key,
      name: row?.name ?? name,
      bars: [],
      lines: 1,
      ends: [],
      order: row ? view.steps.indexOf(row) : Infinity,
    };
    lanes.set(key, lane);
    return lane;
  };
  // One that is still to come has its place already.
  for (const row of view.steps) {
    if ((row.kind === "loop" || row.kind === "reflector") && row.status === "waiting") laneOf(row, row.name, row.id);
  }
  const word = lastWords(outline);
  for (const bar of view.timeline) {
    const own = rows.get(bar.row);
    const lane = laneOf(bar.kind === "decision" ? own : (around(bar.row) ?? own), bar.name, bar.row);
    const free = lane.ends.findIndex((end) => end <= bar.start);
    const line = free < 0 ? lane.ends.length : free;
    lane.ends[line] = bar.end ?? Infinity;
    lane.lines = Math.max(lane.lines, line + 1);
    lane.bars.push({ bar, line, label: labelOf(bar, () => word(own?.step)) });
  }
  return Array.from(lanes.values())
    .toSorted((one, other) => one.order - other.order)
    .map(({ id, name, bars, lines }) => ({ id, name, bars, lines }));
}

const labelOf = (bar: Bar, word: () => string): string => {
  if (bar.kind === "question") return bar.end === null ? "waits for you" : `waited ${timeText(bar.end - bar.start)}`;
  return bar.kind === "call" ? bar.name : bar.kind === "plan" ? "plan" : word();
};

/** `bug?`, of a question that a model is asked: there is no room for more in a bar. */
export function lastWords(outline: Outline | undefined) {
  const known = new Map<string, string>();
  return (id: string | null | undefined): string => {
    if (!outline || !id) return "?";
    const word = known.get(id) ?? /[\p{L}\p{N}_-]+\?$/u.exec(questionOf(stepAt(outline, id)?.condition ?? null))?.[0] ?? "?";
    known.set(id, word);
    return word;
  };
}

const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
/** Between two lines of the scale. */
const GAPS = [
  ...[0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 30].map((seconds) => seconds * SECOND),
  ...[1, 2, 5, 10, 20, 30].map((minutes) => minutes * MINUTE),
  ...[1, 2, 4, 8, 24, 48, 168].map((hours) => hours * HOUR),
];

/** How much time the timeline shows. While the run goes it grows by a half at a time, not with the clock. */
export function spanOf(now: number, isGoing: boolean): number {
  if (!isGoing) return Math.max(now * 1.02, 10);
  let span = 20 * SECOND;
  while (span < now * 1.05) span *= 1.5;
  return span;
}

export type Tick = { at: number; text: string };

/** The lines of the scale, not closer than `room` when all of it is `width` wide. */
export function ticksOf(span: number, width: number, room = 72): Tick[] {
  const gap = GAPS.find((gap) => (gap / span) * width >= room) ?? GAPS.at(-1)!;
  const text = (at: number): string => {
    if (at === 0) return "0";
    if (gap < SECOND) return `${Number((at / SECOND).toFixed(2))}s`;
    // `90s` as long as nobody has to count.
    if (gap < MINUTE && span <= 2 * MINUTE) return `${at / SECOND}s`;
    const [hours, minutes, seconds] = [Math.floor(at / HOUR), Math.floor((at % HOUR) / MINUTE), (at % MINUTE) / SECOND];
    return [hours && `${hours}h`, minutes && `${minutes}m`, seconds && `${seconds}s`].filter(Boolean).join("");
  };
  return Array.from({ length: Math.floor(span / gap) + 1 }, (_, nth) => ({ at: nth * gap, text: text(nth * gap) }));
}

/** `patch · 13:10:06 to 13:10:15 · 9.2s`, with its pass and what a question was answered. */
export function wordsOf({ bar }: LaneBar, view: RunView, clock: (at: number) => string): string {
  const row = view.steps.find(({ id }) => id === bar.row);
  const answer =
    bar.kind === "decision" &&
    view.decisions
      .filter(({ row }) => row === bar.row)
      .flatMap(({ times }) => times)
      .find(({ at }) => at === bar.end)?.answer;
  const name = bar.kind === "decision" ? `${bar.name} asks` : bar.name;
  const time =
    bar.end === null
      ? `since ${clock(bar.start)}`
      : `${clock(bar.start)} to ${clock(bar.end)} · ${timeText(bar.end - bar.start)}`;
  const isUsual = bar.status === "done" || bar.status === "running" || bar.status === "asks";
  const waited = bar.kind === "question" && (row?.question?.answered ? `answered ${row.question.answered}` : "waits for you");
  return [row?.pass, name, waited, answer && `“${answer}”`, time, isUsual ? null : bar.status].filter(Boolean).join(" · ");
}
