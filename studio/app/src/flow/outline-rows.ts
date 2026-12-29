import type { Outline, RunView, Step, StepStatus } from "../core/core";
import { SIGNS, STATUS_WORDS } from "../drawing/look";
import type { Overlay, StepId } from "../drawing/overlay";
import { askingTime, loopOf, type StepRow } from "../runs/on-document";
import { nameOf } from "../write/steps";

/** What the numbers beside the outline are, one after the other. */
export const NUMBERS = ["time", "tokens", "cost"] as const;
export type Numbers = (typeof NUMBERS)[number];
export const nextNumbers = (now: Numbers): Numbers => NUMBERS[(NUMBERS.indexOf(now) + 1) % NUMBERS.length]!;

/** A step of the document, with what the run did there. */
export type OutlineRow = {
  id: StepId;
  depth: number;
  sign: string;
  name: string;
  /** After its name: `→ then`, `2 of 5`. */
  about: string;
  status: StepStatus;
  steers: boolean;
  isWritten: boolean;
  /** When it began, if it still runs: its time isn't there yet. */
  since: number | null;
  /** Instead of a number, for what wasn't run and for a value that a person wrote. */
  words: string;
} & Record<Numbers, string>;

const NOT_RUN: StepStatus[] = ["not-taken", "skipped"];
const goesRound = (kind: string) => kind === "loop" || kind === "reflector";

/**
 * The document's steps as the run has them now, a row for each. What wasn't taken has nothing in it,
 * and a reflector the steps that its model wrote instead of the one that asks for them.
 */
export function outlineRows(outline: Outline, view: RunView, overlay: Overlay): OutlineRow[] {
  const standing = new Map<StepId, StepRow>();
  for (const row of view.steps) if (row.step !== null) standing.set(row.step, row);

  const rowOf = (id: StepId, depth: number, name: string, kind: string, isWritten = false): OutlineRow => {
    const look = overlay.steps[id] ?? { status: "waiting" };
    const { status } = look;
    const isReached = status !== "waiting" && !NOT_RUN.includes(status);
    const row = isReached ? standing.get(id) : undefined;
    const passes = overlay.passes[id];
    const base = {
      id,
      depth,
      name,
      status,
      isWritten,
      steers: false,
      since: null,
      words: NOT_RUN.includes(status) ? STATUS_WORDS[status] : row?.is_edited ? "edited" : "",
    };
    const numbers = { time: row?.time ?? "", tokens: row?.tokens ?? "", cost: row?.cost ?? "" };
    const plain = {
      ...base,
      ...numbers,
      sign: SIGNS[status],
      about: "",
      since: status === "running" || status === "asks" ? (row?.started ?? null) : null,
    };
    if (kind === "if" || kind === "conditional") {
      const decision = view.decisions.findLast((decision) => decision.step === id && decision.kind === "if");
      const answer = isReached ? decision?.times.at(-1) : undefined;
      if (!decision || !answer) return { ...plain, sign: status === "waiting" ? "◆" : plain.sign };
      // How long it was asked for: what followed has its own rows.
      const time = askingTime(view, decision.row, answer) ?? "";
      const way = answer.followed.split(" · ")[0]!;
      return { ...plain, sign: "◆", steers: true, since: null, time, about: way === "goes on" ? "" : `→ ${way}` };
    }
    if (goesRound(kind) && status !== "failed" && status !== "handled" && !NOT_RUN.includes(status)) {
      const about =
        !passes || kind !== "loop"
          ? ""
          : `${passes.now} ${passes.of === null ? (passes.now === 1 ? "pass" : "passes") : `of ${passes.of}`}`;
      return { ...plain, sign: "⟳", about };
    }
    return plain;
  };

  const rowsOf = (step: Step, depth: number): OutlineRow[] => {
    const id = step.document_path;
    const row = rowOf(id, depth, nameOf(step), step.kind);
    if (NOT_RUN.includes(row.status)) return [row];
    const isReflector = step.kind === "reflector";
    const written = isReflector ? (overlay.written[id] ?? []) : [];
    return [
      row,
      ...step.steps.slice(isReflector ? 1 : 0).flatMap((inside) => rowsOf(inside, depth + 1)),
      ...written.map((step) => rowOf(step.id, depth + 1, step.name, step.kind, true)),
    ];
  };
  return outline.steps.flatMap((step) => rowsOf(step, 0));
}

/** The row for a place in the drawing: a loop's question is the loop's, and that of a reflector the reflector's. */
export function rowFor(rows: OutlineRow[], id: StepId | null): StepId | null {
  if (id === null) return null;
  for (let at: string | undefined = loopOf(id) ?? id; at; at = /^(.*)[./][^./]+$/.exec(at)?.[1]) {
    if (rows.some((row) => row.id === at)) return at;
  }
  return null;
}
