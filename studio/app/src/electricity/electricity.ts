import { createSignal, flush } from "solid-js";
import type { Core, ElectricityReport } from "../core/core";
import { toast } from "../kit/toast";

export type ElectricityStart = {
  core: Core;
  failed: (error: unknown) => void;
  /** Whether another dialog is open. One is shown at a time, and what the person is at goes first. */
  isBehind: () => boolean;
};

/** What the app found when it looked for electricity, and what it asks and says about it. */
export function createElectricity({ core, failed, isBehind }: ElectricityStart) {
  const [report, setReport] = createSignal<ElectricityReport | null>(null);
  const [wantsToAsk, setWantsToAsk] = createSignal(false);
  const [unread, setUnread] = createSignal<ElectricityReport["path_advice"]>(null);
  const [isFree, setFree] = createSignal(true);
  let isLooking = false;

  const take = async (coming: () => Promise<ElectricityReport>) => {
    if (isLooking) return;
    isLooking = true;
    try {
      const next = await coming();
      setReport(next);
      // The line first, with its button. A dialog that opens in the same update as a button is put on
      // the page is shown again and again, without end (UI SDK 0.1.0-beta.20).
      flush();
      setWantsToAsk(next.asks);
      if (next.path_advice) setUnread(next.path_advice);
      if (next.news) toast(next.news);
      if (next.problem) failed(next.problem);
    } catch (error) {
      failed(error);
    } finally {
      isLooking = false;
    }
  };
  const look = () => take(() => core.lookForElectricity());
  const isInFront = () => isFree() && !isBehind();
  const asking = () => wantsToAsk() && isInFront();

  return {
    line: () => report()?.line,
    /** Somebody else's electricity, if it is older than the app's own. */
    older: () => report()?.older ?? null,
    /** Whether the question about the older one is open. */
    asking,
    ask: () => setWantsToAsk(true),
    /** Closed without an answer, it is asked again at the next start. */
    notNow: () => setWantsToAsk(false),
    /** How a terminal finds it. One question at a time: it waits for the other one. */
    advice: () => (wantsToAsk() || !isInFront() ? null : unread()),
    adviceRead: () => setUnread(null),
    /**
     * Told after each change of `isBehind`, in an update of its own: what closes the other dialog can
     * bring a button to the page, and a dialog mustn't open together with one (see `take`).
     */
    setFree,
    look,
    /** An update waits until no run goes any more. */
    async lookAgain() {
      if (!report()?.waits || isLooking) return;
      const going = await core.goingRuns().catch(() => null);
      if (going?.length === 0) await look();
    },
    async answer(replace: boolean) {
      const asked = report()?.older;
      setWantsToAsk(false);
      if (asked) await take(() => core.replaceElectricity(asked, replace));
    },
  };
}
