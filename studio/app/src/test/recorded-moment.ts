import { applyRunChange } from "../core/run-changes";
import { recordedRuns } from "../core/stand-in-runs";

/** A recorded run, as it was so many milliseconds after its start, or at its end. */
export async function recordedMoment(name: string, at = Infinity) {
  const { outline, first, changes } = (await recordedRuns()).runs[name]!;
  const view = changes.filter(([when]) => when <= at).reduce((view, [, change]) => applyRunChange(view, change), first);
  return { outline, view };
}
