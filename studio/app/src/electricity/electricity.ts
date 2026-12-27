import { createSignal, flush } from "solid-js";
import type { Core, ElectricityReport } from "../core/core";
import { toast } from "../kit/toast";

export type ElectricityStart = { core: Core; failed: (error: unknown) => void };

/** What the app found when it looked for electricity, and what it asks and says about it. */
export function createElectricity({ core, failed }: ElectricityStart) {
  const [report, setReport] = createSignal<ElectricityReport | null>(null);
  const [asking, setAsking] = createSignal(false);
  const [advice, setAdvice] = createSignal<ElectricityReport["path_advice"]>(null);

  const take = async (coming: Promise<ElectricityReport>) => {
    try {
      const next = await coming;
      setReport(next);
      // The line first, with its button. A dialog that opens in the same update as a button is put on
      // the page is shown again and again, without end (UI SDK 0.1.0-beta.20).
      flush();
      setAsking(next.asks);
      if (next.path_advice) setAdvice(next.path_advice);
      if (next.news) toast(next.news);
      if (next.problem) failed(next.problem);
    } catch (error) {
      failed(error);
    }
  };

  return {
    line: () => report()?.line,
    /** Somebody else's electricity, if it is older than the app's own. */
    older: () => report()?.older ?? null,
    /** Whether the question about the older one is open. */
    asking,
    ask: () => setAsking(true),
    /** Closed without an answer, it is asked again at the next start. */
    notNow: () => setAsking(false),
    /** How a terminal finds it. One question at a time: it waits for the other one. */
    advice: () => (asking() ? null : advice()),
    adviceRead: () => setAdvice(null),
    look: () => take(core.lookForElectricity()),
    async answer(replace: boolean) {
      const asked = report()?.older;
      setAsking(false);
      if (asked) await take(core.replaceElectricity(asked, replace));
    },
  };
}
