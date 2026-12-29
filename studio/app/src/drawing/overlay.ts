/** A step's `document_path`; for the question of a loop, with `.while` after it. */
export type StepId = string;

/** `waiting` hasn't had its turn yet, `asks` waits for a person. */
export type StepStatus = "waiting" | "running" | "asks" | "done" | "failed" | "handled" | "skipped" | "not-taken" | "cancelled";

/**
 * How a step is in a run. `line` is said instead of its kind, `answer` is what a decision said. `aloud` stands for a
 * `line` that counts: a screen reader would begin again with every second.
 */
export type StepLook = { status: StepStatus; line?: string; aloud?: string; answer?: string };

/** A step that a model wrote into a reflector. Its look is under its own `id`. */
export type WrittenStep = { id: StepId; kind: string; name: string };

/** A run on the document. */
export type Overlay = {
  steps: Record<StepId, StepLook>;
  passes: Record<StepId, { now: number; of: number | null; word: "pass" | "plan" }>;
  written: Record<StepId, WrittenStep[]>;
};
