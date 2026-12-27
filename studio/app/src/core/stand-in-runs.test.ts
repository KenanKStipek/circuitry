import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { RunNews, RunView } from "./core";
import { applyRunChange } from "./run-changes";
import { recordedRuns, standInRuns } from "./stand-in-runs";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

const { runs: recorded } = await recordedRuns();

/** What a page has after the news. */
async function page() {
  const runs = standInRuns(new URLSearchParams());
  const heard: RunNews[] = [];
  await runs.onRunNews((news) => void heard.push(news));
  const view = () =>
    heard.reduce<RunView | null>((view, news) => {
      if (news.run) return news.run;
      return news.run_change && view ? applyRunChange(view, news.run_change) : view;
    }, null);
  return { runs, heard, view };
}

it("plays a run that is started, from its first view to its last", async () => {
  const { runs, view } = await page();
  const id = await runs.startRun("issue.yml", [], { label: null, engine: null });
  await runs.openRun(id);
  expect(view()?.run.status).toBe("running");
  await vi.advanceTimersByTimeAsync(36_000);
  expect(view()?.passes[0]?.now).toBe(2);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(view()).toEqual(recorded["issue"]!.last);
});

it("stops a run once, and then it is over", async () => {
  const { runs, view } = await page();
  const id = await runs.startRun("issue.yml", [], { label: null, engine: null });
  await runs.openRun(id);
  await vi.advanceTimersByTimeAsync(20_000);
  await runs.stopRun(id);
  const stopped = view();
  expect(stopped?.run.status).toBe("stopped");
  await vi.advanceTimersByTimeAsync(60_000);
  expect(view()).toEqual(stopped);
  await expect(runs.stopRun(id)).rejects.toThrow("has ended");
});

it("tells the list while it is shown, with the run that goes at the top", async () => {
  const { runs, heard } = await page();
  await runs.showRuns(true);
  await runs.startRun("issue.yml", [], { label: null, engine: null });
  const lists = heard.map((news) => news.runs?.lines.map((line) => line.group));
  expect(lists[0]).not.toContain("running");
  expect(lists[1]?.[0]).toBe("running");
  await runs.showRuns(false);
  await vi.advanceTimersByTimeAsync(90_000);
  expect(heard).toHaveLength(2);
});

it("looks into the open run only", async () => {
  const { runs } = await page();
  await expect(runs.runValues("issue")).rejects.toThrow("isn't open");
  await runs.openRun("issue");
  expect((await runs.runStep("issue", "prime.triage.fix.iter_1.review"))?.names).toContain("pass 2");
  expect((await runs.runValues("issue")).count).toBe(13);
  await expect(runs.openRun("gone")).rejects.toThrow("isn't there");
});
