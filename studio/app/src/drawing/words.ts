import type { Condition, Step } from "../core/core";

/** Every step inside this one, at any depth. */
export const countSteps = (steps: Step[]): number => steps.reduce((sum, step) => sum + 1 + countSteps(step.steps), 0);

export const several = (count: number, one: string) => `${count} ${one}${count === 1 ? "" : "s"}`;

/** What a step is called: by its name, or by what it is. */
export const titleOf = (step: Step) => step.name?.text || step.kind || "step";

/** What kind of step it is, and what it runs. */
export function noteOf(step: Step): string {
  if (step.kind === "tool" && step.provider) return `tool · ${step.provider}`;
  if (step.kind === "use" && step.uses) return `use · ${step.uses.document.text.split(/[\\/]/).at(-1)}`;
  if (!step.kind) return "no type";
  return step.name ? step.kind : "";
}

const CONTAINERS = ["dynamic", "loop", "reflector", "use"];
export const isContainer = (step: Step) => CONTAINERS.includes(step.kind);

/** What a folded frame, or one without a step, says instead of showing them. */
export const foldedNote = (step: Step) => {
  const count = countSteps(step.steps);
  return `${step.kind} · ${count ? several(count, "step") : "no steps"}`;
};

/**
 * The question of an `if` or a `while` in one line. A prompt often reads something first and asks
 * at its end, so it's the last sentence that asks, without the templates in it.
 */
export function questionOf(condition: Condition | null): string {
  const text = condition?.text?.text.trim() ?? "";
  if (!text) return "no condition";
  const inOneLine = (part: string) => part.replaceAll(/\s+/g, " ").trim();
  if (condition?.mode === "cel") return inOneLine(text);
  const words = text.replaceAll(/\{\{\{?[^}]*\}?\}\}/g, "\n");
  const sentences = words.match(/[^.!?\n]+[.!?]*/g)?.map(inOneLine) ?? [];
  const asked = sentences.filter((sentence) => sentence.endsWith("?")).at(-1);
  return asked ?? sentences.filter(Boolean).at(-1) ?? inOneLine(text);
}

const limit = (step: Step, ...names: string[]) => step.limits.find(({ name }) => names.includes(name))?.value;

/** The most passes that a loop makes, or plans that a reflector asks for. A loop over a list has none of its own. */
export function mostPasses(step: Step): number | null {
  const most = limit(step, "max_iterations");
  if (step.kind === "reflector") return most ?? 1;
  return step.kind === "loop" ? (most ?? null) : null;
}

/** What a frame says about its steps, beside its name. */
export function frameNote(step: Step): string {
  switch (step.kind) {
    case "loop":
      return loopNote(step);
    case "reflector": {
      const plans = mostPasses(step)!;
      const steps = limit(step, "max_effects", "max_steps");
      if (plans === 1) return `one plan${steps ? ` of up to ${several(steps, "step")}` : ""}`;
      return `up to ${several(plans, "plan")}${steps ? `, ${several(steps, "step")} each` : ""}`;
    }
    case "dynamic": {
      if (step.steps.length < 2) return "";
      if (step.flow === "chain") return "one after the other";
      const together = limit(step, "max_concurrency");
      return `side by side${together ? `, ${together} at a time` : ""}`;
    }
    default:
      return noteOf(step);
  }
}

function loopNote(step: Step): string {
  const most = mostPasses(step);
  const upTo = most === null ? "" : `up to ${most === 1 ? "1 pass" : `${most} passes`}`;
  if (!step.each) return upTo;
  const over = `each ${step.each.as} in ${step.each.in ?? "a list"}`;
  return [over, step.flow === "tree" ? "side by side" : "", upTo].filter(Boolean).join(", ");
}

/** `pass 2 of 5`, `plan 1 of 3`, `pass 4`. */
export const passNote = (passes: { now: number; of: number | null; word: string }) =>
  `${passes.word} ${passes.now}${passes.of === null ? "" : ` of ${passes.of}`}`;
