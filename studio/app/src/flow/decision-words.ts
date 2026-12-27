import type { Step } from "../core/core";
import { mostPasses } from "../drawing/words";
import { visible } from "../kit/quoted";
import type { Answer, Decision } from "../runs/on-document";
import { nameOf } from "../write/steps";

const OTHERS: Record<string, string> = {
  yes: "no",
  no: "yes",
  true: "false",
  false: "true",
  done: "not done",
  "not done": "done",
};

/** `If it had said no`: the heading of what would have followed. */
export const ifItHadSaid = ({ answer }: Answer, { mode }: Decision) =>
  `If it had ${mode === "cel" ? "been" : "said"} ${OTHERS[answer] ?? `other than ${visible(answer)}`}`;

/** What would have happened then, in a sentence or two. The core has it in short: `pass 4`, `else · answer`, `goes on`. */
export function whatElse({ kind }: Decision, { otherwise }: Answer, step: Step): string {
  if (kind === "if") {
    const [way = "", names] = otherwise.split(" · ");
    return names
      ? `The steps of “${way}” would have run: ${visible(names)}.`
      : "The run would have gone on after it, for there is no other way.";
  }
  const pass = /^pass (\d+)$/.exec(otherwise)?.[1];
  if (!pass) return `The loop would have ended${otherwise.replace(/^ends/, "")}.`;
  const most = mostPasses(step);
  const first = step.steps[0];
  const begins = `Pass ${pass}${most === null ? "" : ` of ${most}`} would have started${first ? ` with ${visible(nameOf(first))}` : ""}.`;
  return most === null ? begins : `${begins} After pass ${most} the loop stops, whatever ${stops(step)} says.`;
}

const stops = (step: Step) => (step.condition?.mode === "cel" ? "the condition" : "the model");

/** Where the outcome is in the state, for a step that reads it. */
export function onTheRecord({ kind, row }: Decision, record: string | null): { path: string; value: string }[] {
  let value: unknown;
  try {
    value = (JSON.parse(record ?? "null") as { value?: unknown } | null)?.value;
  } catch {
    return [];
  }
  const found = (...keys: string[]) => {
    const at = keys.reduce<unknown>(
      (inside, key) => (inside && typeof inside === "object" ? (inside as Record<string, unknown>)[key] : undefined),
      value,
    );
    const path = `${row}.value.${keys.join(".")}`;
    return typeof at === "string" || typeof at === "number" || typeof at === "boolean" ? [{ path, value: String(at) }] : [];
  };
  return kind === "if" ? found("branch") : [...found("iterations"), ...found("termination", "reason")];
}

/** What it read, as a quote: without the marks of Markdown, which say nothing in one line. */
export const quoted = (short: string): string =>
  short
    .replace(/^```\w*\s+/, "")
    .replaceAll(/(^|\s)(?:\*\*|__)(?=\S)/g, "$1")
    .replaceAll(/(?<=\S)(?:\*\*|__)(?=[\s.,:;!?)]|$)/g, "")
    .replaceAll(/`([^`]+)`/g, "$1");
