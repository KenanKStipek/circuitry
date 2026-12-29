import type { Condition, Step } from "../core/core";
import { visible } from "../kit/quoted";

/** Every step inside this one, at any depth. */
export const countSteps = (steps: Step[]): number => steps.reduce((sum, step) => sum + 1 + countSteps(step.steps), 0);

export const several = (count: number, one: string) => `${count} ${one}${count === 1 ? "" : "s"}`;

/** What a step is called: by its name, or by what it is. */
export const titleOf = (step: Step) => step.name?.text || step.kind || "step";

/** What kind of step it is, and what it runs. */
export function noteOf(step: Step): string {
  if (step.kind === "tool" && step.provider) return `tool · ${visible(step.provider)}`;
  if (step.kind === "use" && step.uses) return `use · ${visible(step.uses.document.text.split(/[\\/]/).at(-1)!)}`;
  if (!step.kind) return "no type";
  return step.name ? step.kind : "";
}

const CONTAINERS = ["dynamic", "loop", "reflector", "use"];
export const isContainer = (step: Step) => CONTAINERS.includes(step.kind);

/** Whether the steps in it run side by side: its own, or those of the document that it uses. A loop has passes. */
export const isTree = (step: Step) => step.flow === "tree" && (step.kind === "dynamic" || step.kind === "use");

/** What a folded frame, or one without a step, says instead of showing them. */
export const foldedNote = (step: Step) => {
  const count = countSteps(step.steps);
  return `${step.kind} · ${count ? several(count, "step") : "no steps"}`;
};

const inOneLine = (text: string) => text.replaceAll(/\s+/g, " ").trim();

/** All that an `if` or a `while` asks, in one line. */
export const wholeQuestion = (condition: Condition | null) => inOneLine(condition?.text?.text ?? "") || "no condition";

/**
 * After a line that only says what is read (`Request: {{input.request}}`) a new sentence begins,
 * unless it goes on in small letters.
 */
const AFTER_WHAT_IS_READ = /(^|\n\s*\n|[.!?:])\s*(?:…\s*)+\n(?!\s*\p{Ll})/gu;
/**
 * Not at the point in `e.g. a`, `Mr. Smith`, `J. Smith` or `no. 1`: a piece of a sentence can say
 * its opposite. An abbreviation that isn't here (`Sen. Smith`) still ends one.
 */
const BETWEEN_SENTENCES =
  /(?<=[.!?])(?<!(?<![\p{L}\p{N}])(?:\p{Lu}|Mr|Mrs|Ms|Dr|Prof|St|Jr|Sr|Inc|Ltd|Corp|Co|vs|etc|e\.g|i\.e)\.) (?![\p{Ll}\d])/u;

/** `state.prime.` and `state.` before what an expression reads, or a text in quotes, which stays. */
const STATE_OR_QUOTED = /("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')|(?<![\w.])state\.(?:prime\.)?/g;

/**
 * The question of an `if` or a `while`, short enough for its box. An expression is without the
 * `state.` that everything it reads begins with. A prompt often reads something
 * first and asks at its end, so it's the last sentence that asks, with `…` for a template in it.
 */
export function questionOf(condition: Condition | null): string {
  const whole = wholeQuestion(condition);
  if (!condition?.text) return whole;
  if (condition.mode === "cel") return whole.replaceAll(STATE_OR_QUOTED, (_, quoted?: string) => quoted ?? "");
  return questionIn(condition.text.text) ?? whole;
}

/** The sentence of a prompt that asks, or its last one. */
export function questionIn(prompt: string): string | undefined {
  const paragraphs = prompt
    .replaceAll(/\{\{\{?[^}]*\}?\}\}/g, "…")
    .replaceAll(AFTER_WHAT_IS_READ, "$1\n\n")
    .split(/\n\s*\n/);
  const sentences = paragraphs
    .flatMap((paragraph) => inOneLine(paragraph).split(BETWEEN_SENTENCES))
    .filter((sentence) => /[\p{L}\p{N}]/u.test(sentence));
  return sentences.findLast((sentence) => sentence.endsWith("?")) ?? sentences.at(-1);
}

/** Whether a loop asks its question before the first pass, and not only after it. */
export const asksFirst = (step: Step) => !step.min_iterations;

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
  const over = `each ${visible(step.each.as)} in ${visible(step.each.in ?? "a list")}`;
  return [over, step.flow === "tree" ? "side by side" : "", upTo].filter(Boolean).join(", ");
}

/** `pass 2 of 5`, `plan 1 of 3`, `pass 4`. */
export const passNote = (passes: { now: number; of: number | null; word: string }) =>
  `${passes.word} ${passes.now}${passes.of === null ? "" : ` of ${passes.of}`}`;
