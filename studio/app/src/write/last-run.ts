import type { LastRun, Step } from "../core/core";

export type LastStep = LastRun["steps"][number];

/**
 * What a step did in the latest run of its document. The document may have changed since, so another step can
 * be at the same place now: of one with another name or kind nothing is known.
 */
export const lastOf = (run: LastRun | null, step: Step): LastStep | undefined =>
  run?.steps.find(
    (last) => last.step === step.document_path && last.kind === step.kind && (!step.name || step.name.text === last.name),
  );
