import type { Outline, RunView, Step } from "../core/core";
import type { StepId } from "../drawing/overlay";
import { loopOf, WHILE, type Bar, type Decision, type Place, type Plan } from "../runs/on-document";
import { allSteps } from "../write/steps";

// From what the timeline and the story tell of to the step that it is about, and what the pane on the right shows of it.

export type StoryLine = RunView["story"][number];

/** The question's place in the drawing. That of a reflector is the step that asks for the plan. */
function placeOfDecision(outline: Outline | undefined, decision: Decision | undefined): Place | null {
  if (!decision?.step) return null;
  const { step, row, kind } = decision;
  if (kind === "while") return { step: step + WHILE, row };
  return kind === "if" ? { step, row } : placeOfPlan(outline, step, row);
}

function placeOfPlan(outline: Outline | undefined, step: StepId | null, row: string): Place | null {
  if (step === null) return null;
  const asks = outline && stepAt(outline, step)?.steps[0];
  return { step: asks?.document_path ?? step, row: asks?.name ? `${row}.inner.${asks.name.text}` : row };
}

function placeOfRow(view: RunView, id: string): Place | null {
  const row = view.steps.find((step) => step.id === id);
  return row?.step ? { step: row.step, row: id } : null;
}

export function placeOfBar(view: RunView, { row, kind, end }: Bar): Place | null {
  if (kind !== "decision") return placeOfRow(view, row);
  const its = view.decisions.filter((decision) => decision.row === row && decision.kind !== "done");
  const decision = its.find(({ times }) => times.some(({ at }) => at === end)) ?? its[0];
  // Before the first answer there is no decision yet: it is the loop or the `if` itself.
  return placeOfDecision(undefined, decision) ?? placeOfRow(view, row);
}

/** `plan` is the plan that the line tells of. */
export function placeOfStory(view: RunView, outline: Outline | undefined, line: StoryLine): (Place & { plan?: string }) | null {
  const [, id] = /^(.*)#(?:\d+|plan)$/.exec(line.id) ?? [];
  const plan = line.sign === "plan" ? view.written.find((plan) => plan.id === id) : undefined;
  const place = plan
    ? placeOfPlan(outline, plan.step, plan.row)
    : placeOfDecision(
        outline,
        view.decisions.find((decision) => decision.id === id),
      );
  if (place) return plan ? { ...place, plan: plan.id } : place;
  return line.row === null ? null : placeOfRow(view, line.row);
}

export const stepAt = (outline: Outline, id: StepId): Step | undefined =>
  allSteps(outline.steps).find(({ step }) => step.document_path === id)?.step;

/** What there is to see of the selected place: a question with its answers, the plans of a model, or a step. */
export type About =
  | { kind: "decision"; step: Step; decision: Decision | undefined }
  | { kind: "plan"; step: Step; plans: Plan[] }
  | { kind: "step" };

export function aboutOf(outline: Outline | undefined, view: RunView, place: Place | null): About {
  if (!outline || !place) return { kind: "step" };
  const loop = loopOf(place.step);
  const id = loop ?? place.step;
  const found = allSteps(outline.steps).find(({ step }) => step.document_path === id);
  if (!found) return { kind: "step" };
  const { step, around } = found;
  if (loop !== null || step.condition?.field === "if") {
    const its = view.decisions.filter((other) => other.step === id && other.kind === (loop === null ? "if" : "while"));
    return { kind: "decision", step, decision: its.find(({ row }) => row === place.row) ?? its.at(-1) };
  }
  const reflector = around.at(-1);
  if (reflector?.kind === "reflector" && reflector.steps[0] === step) {
    const plans = view.written.filter(({ step, row }) => step === reflector.document_path && place.row.startsWith(`${row}.`));
    // Until there is one, it is a step that writes.
    if (plans.length > 0) return { kind: "plan", step: reflector, plans };
  }
  return { kind: "step" };
}
