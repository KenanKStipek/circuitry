import type { Outline, RunStatus, RunView, Step, StepStatus } from "../core/core";
import type { Overlay, StepId, StepLook } from "../drawing/overlay";
import { STATUS_WORDS } from "../drawing/look";
import { asksFirst } from "../drawing/words";
import { allSteps } from "../write/steps";
import { timeText } from "./clock";
import { silenceOf } from "./silence";

// Where a run is on the document that made it. Nothing here keeps anything: all of it follows from
// the document's outline and the run's view.

export type StepRow = RunView["steps"][number];
export type Decision = RunView["decisions"][number];
export type Answer = Decision["times"][number];
export type Plan = RunView["written"][number];
export type Bar = RunView["timeline"][number];

export const isGoing = (status: RunStatus | undefined) =>
  status === "starting" || status === "running" || status === "waits" || status === "stopping";

/** Its engine isn't there, and an answer starts it again. */
export const isOver = (status: RunStatus | undefined) => !isGoing(status) && status !== "paused";

/** The question of a loop has no row: it is the loop's `while`. */
export const WHILE = ".while";
export const loopOf = (id: StepId) => (id.endsWith(WHILE) ? id.slice(0, -WHILE.length) : null);

/** Not reached: nothing can be said of it but that. */
const isStill = (status: StepStatus) => status === "waiting" || status === "not-taken" || status === "skipped";

/** The numbers of the newest pass of each loop, by the loop's row. */
function newestPasses(rows: StepRow[]): Map<string, number> {
  const newest = new Map<string, number>();
  for (const { id } of rows) {
    const [, around, pass] = /^(.*)\.iter_(\d+)$/.exec(id) ?? [];
    if (around) newest.set(around, Math.max(newest.get(around) ?? 0, Number(pass)));
  }
  return newest;
}

/** A row's place on the document, for a moment of a run. */
export function onDocument(outline: Outline, view: RunView) {
  const steps = new Map(allSteps(outline.steps).map(({ step }) => [step.document_path, step]));
  const rows = new Map(view.steps.map((row) => [row.id, row]));
  const newest = newestPasses(view.steps);

  /** Whether it is of a pass before the one that goes on now. The document's steps wait for theirs then. */
  const isBefore = (id: string): boolean => {
    for (const { index, 1: pass } of id.matchAll(/\.iter_(\d+)(?=\.|$)/g)) {
      const around = id.slice(0, index);
      const loop = rows.get(around);
      // A model's plan stays until the next one, and passes that run side by side are all of now.
      if (!loop || loop.status !== "running" || steps.get(loop.step ?? "")?.flow === "tree") continue;
      if (Number(pass) < (newest.get(around) ?? 0)) return true;
    }
    return false;
  };

  /** The row that stands for each step: the last one, but of those that run side by side one that runs. */
  const standing = new Map<StepId, StepRow>();
  for (const row of view.steps) {
    if (row.step === null) continue;
    const other = standing.get(row.step);
    if (!other || (other.status !== "running" && !isStill(row.status)) || row.status === "running" || isStill(other.status)) {
      standing.set(row.step, row);
    }
  }
  return { steps, rows, isBefore, standing };
}

/** How long a question took a model: its bar ends when it was answered. */
export function askingTime(view: RunView, row: string, { at }: Answer): string | null {
  const bar = view.timeline.find((bar) => bar.kind === "decision" && bar.row === row && bar.end === at);
  return bar && bar.end !== null ? timeText(bar.end - bar.start) : null;
}

const said = (...words: (string | null | undefined)[]) => words.filter(Boolean).join(" · ");

/** When the last step in it ended, which is when a loop began to ask. */
const lastEnd = (view: RunView, row: StepRow) =>
  Math.max(row.started ?? 0, ...view.steps.filter(({ id }) => id.startsWith(`${row.id}.`)).map(({ ended }) => ended ?? 0));

/** The core's word for a question that a model is thinking about. */
const DECIDING = "deciding";

function lookOfRow(row: StepRow, now: number): StepLook {
  const { status, kind, line, started, time } = row;
  const silence = silenceOf(row, now);
  if (silence !== null) return { status, line: `nothing for ${silence}`, aloud: "nothing from its model for a while" };
  if (status === "running") return { status, line: said(line, started === null ? null : timeText(now - started)) };
  if (status === "asks") return { status, line: STATUS_WORDS.asks };
  if (status === "failed" || status === "handled") return { status, line: said(STATUS_WORDS[status], time) };
  return status === "done" && line && kind !== "yield" ? { status, line } : { status };
}

/** The run on the document, `now` milliseconds after its start. */
export function overlayOf(outline: Outline, view: RunView, now: number): Overlay {
  const { steps, isBefore, standing } = onDocument(outline, view);
  const looks: Overlay["steps"] = {};
  for (const [id, row] of standing) looks[id] = isBefore(row.id) ? { status: "waiting" } : lookOfRow(row, now);

  const lastDecision = (id: StepId, kind: Decision["kind"]) =>
    view.decisions.findLast((decision) => decision.step === id && decision.kind === kind);

  // What ran in a document that is used can be in the earlier run alone.
  for (const [user, row] of standing) {
    if (!row.is_reused || steps.get(user)?.uses == null) continue;
    for (const { step } of allSteps(steps.get(user)!.steps)) {
      looks[step.document_path] ??= { status: "skipped", line: "in the earlier run" };
    }
  }

  for (const [id, step] of steps) {
    const row = standing.get(id);
    if (step.condition?.field === "if") {
      const decision = lastDecision(id, "if");
      const answer = decision?.times.at(-1);
      if (row && isStill(looks[id]!.status)) continue;
      if (decision && answer && !isBefore(decision.row)) {
        const line = said(decision.name, askingTime(view, decision.row, answer));
        looks[id] = { status: "done", line, answer: answer.answer };
      }
    } else if (step.condition?.field === "while") {
      looks[id + WHILE] = lookOfWhile(step, row, looks[id]?.status);
    }
    if (step.kind === "reflector" && step.steps[0]) {
      const asks = step.steps[0].document_path;
      const look = looks[asks];
      const answer = lastDecision(id, "done")?.times.at(-1);
      if (look?.status === "done") looks[asks] = { status: "done", ...(answer?.is_yes ? { answer: "done" } : {}) };
    }
  }

  function lookOfWhile(step: Step, row: StepRow | undefined, status: StepStatus = "waiting"): StepLook {
    if (!row || isStill(status)) return { status };
    if (row.status === "running" && row.line === DECIDING) {
      return { status: "running", line: said(DECIDING, timeText(now - lastEnd(view, row))) };
    }
    const answer = view.decisions.find((decision) => decision.row === row.id && decision.kind === "while")?.times.at(-1);
    const pass = view.steps.findLast(({ id }) => id.startsWith(`${row.id}.iter_`) && !id.slice(row.id.length + 1).includes("."));
    // One that asks after a pass is asked anew in the next one.
    const isNew = !asksFirst(step) && (pass?.started ?? 0) >= (answer?.at ?? 0);
    if (row.status === "running" && (!answer || isNew)) return { status: "waiting" };
    // It has made all the passes that it can, and nobody was asked.
    return answer ? { status: "done", answer: answer.answer } : { status: "skipped" };
  }

  const written: Overlay["written"] = {};
  for (const plan of view.written) {
    if (plan.step === null || plan.refused !== null || plan.steps.length === 0) continue;
    written[plan.step] = plan.steps.map(({ name, kind }) => ({ id: `${plan.step}/${name ?? kind}`, kind, name: name ?? kind }));
    for (const { id } of written[plan.step]!) looks[id] ??= { status: "waiting", line: "checked" };
    for (const { id } of written[plan.step]!)
      if (looks[id]!.status === "waiting") looks[id] = { status: "waiting", line: "checked" };
  }
  const passes: Overlay["passes"] = {};
  for (const { step, now: done, of, word } of view.passes) {
    if (step !== null && done > 0) passes[step] = { now: done, of, word };
  }
  return { steps: looks, passes, written };
}

/** A step of the document, and the row of the run that it is about. */
export type Place = { step: StepId; row: string };

/**
 * Where a row is on the document. For a step that the drawing doesn't have, such as one in the document that a step in a
 * model's plan uses, that is the nearest step around it.
 */
export function placeOfRow(view: RunView, id: string): Place | null {
  const steps = new Map(view.steps.map(({ id, step }) => [id, step]));
  if (!steps.has(id)) return null;
  for (let at: string | undefined = id; at; at = /^(.*)\.[^.]+$/.exec(at)?.[1]) {
    const step = steps.get(at);
    if (step) return { step, row: id };
  }
  return null;
}

/** The open question of the row at a place. */
export const questionAt = (view: RunView, place: Place | null): string | null =>
  view.steps.find(({ id, status }) => id === place?.row && status === "asks")?.question?.id ?? null;

/** Where the work is: what began last of all that runs. When it is over, where it failed or ended. */
export function placeOfWork(view: RunView): Place | null {
  const holdsOthers = (at: number) => (view.steps[at + 1]?.depth ?? 0) > view.steps[at]!.depth;
  const placeOf = (row: StepRow | undefined): Place | null => {
    const place = row ? placeOfRow(view, row.id) : null;
    return place && row?.step && row.kind === "loop" && row.line === DECIDING ? { ...place, step: place.step + WHILE } : place;
  };
  const own = view.steps.filter((row, at) => !["pass", "plan"].includes(row.kind) && (!holdsOthers(at) || row.line === DECIDING));
  const latest = (rows: StepRow[], at: "started" | "ended") =>
    rows.reduce<StepRow | undefined>((last, row) => (last && (last[at] ?? 0) > (row[at] ?? 0) ? last : row), undefined);
  const running = latest(
    own.filter(({ status }) => status === "running"),
    "started",
  );
  // A question comes first: nobody else can answer it.
  const asking = own.find(({ status }) => status === "asks");
  if (asking ?? running ?? isGoing(view.run.status)) return placeOf(asking ?? running);
  const failed = own.find(({ status }) => status === "failed" || status === "cancelled");
  return placeOf(
    failed ??
      latest(
        own.filter(({ ended }) => ended !== null),
        "ended",
      ),
  );
}
