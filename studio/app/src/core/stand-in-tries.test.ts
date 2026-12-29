import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { RunNews, RunOptions, RunView, TryView, TryWith } from "./core";
import { applyRunChange } from "./run-changes";
import { recordedDocuments } from "./stand-in-core";
import { recordedRuns, standInRuns } from "./stand-in-runs";
import { recordedTries } from "./stand-in-tries";

beforeEach(() => void vi.useFakeTimers({ now: Date.parse("2026-12-24T21:12:00.000Z") }));
afterEach(() => void vi.useRealTimers());

const REVIEW = "prime.triage.fix.iter_1.review";
const YES: RunOptions = { label: null, engine: null, allow: [] };
const NEW = "Ask for one change only if a caller would notice it. Otherwise approve it.";
const issue = (await recordedDocuments()).find(({ name }) => name === "issue")!.text;
const written = (await recordedTries()).step.prompt!.text;
await recordedRuns();

const on = (model: string | null, prompt: string | null = null): TryWith => ({
  prompt,
  model: model === null ? null : { provider: "ollama", model },
});

async function page(address = "") {
  const runs = standInRuns(
    new URLSearchParams(address),
    async () => [],
    async () => issue,
  );
  const tries = new Map<string, TryView>();
  let view: RunView | null = null;
  await runs.onRunNews((news: RunNews) => {
    if (news.try) tries.set(news.try.id, news.try);
    else if (news.run) view = news.run;
    else if (news.run_change) view = applyRunChange(view!, news.run_change);
  });
  return { runs, tries, view: () => view! };
}

it("has the moment of design/try.png", async () => {
  const { runs } = await page("tries=yes");
  const { as_it_ran, prompt, names } = await runs.tryStepOf("issue", REVIEW);
  expect(names).toEqual(["triage", "fix", "pass 2", "review"]);
  expect(prompt).toMatchObject({ line: 33, file: null });
  const shown = [as_it_ran, ...(await runs.tries("issue")).map(({ came }) => came)].map(
    ({ line, time, tokens, cost, question }) => [line, time, tokens, cost, question?.answer, question?.leads],
  );
  expect(shown).toEqual([
    ["claude_code / sonnet", "7.2s", "4.6 kt", "$0.02", "yes", "again"],
    ["ollama / molmo3:8b, on this Mac", "3.7s", "308 t", "$0", "no", "go on"],
    ["ollama / qwen4, on this Mac", "1m54s", "3.6 kt", "$0", "no", "go on"],
  ]);
});

it("has the moment of design/go-on.png", async () => {
  const { runs, view } = await page();
  const id = await runs.goOn("issue", REVIEW, { value: "**Approve.**" }, YES);
  await runs.openRun(id);
  await vi.advanceTimersByTimeAsync(17_100);
  const { run, steps, passes, timeline, decisions } = view();
  expect(run).toMatchObject({ status: "running", from: { is_edited: true, place: "pass 2 › review" } });
  expect(run.totals).toMatchObject({ tokens: "14.1 kt", cost: "≥$0.04" });
  expect(steps.find(({ id }) => id === REVIEW)?.line).toBe("edited by you");
  expect(steps.filter(({ status }) => status === "running").at(-1)).toMatchObject({ name: "issue_reply", line: "writing" });
  expect(passes.map(({ word, now, of }) => `${word} ${now} of ${of}`)).toEqual(["pass 2 of 5", "plan 1 of 3"]);
  expect(decisions.map(({ times }) => times[0]?.answer)).toEqual(["yes", "no", "not done"]);
  expect(timeline.map(({ name }) => name)).toEqual(["fix", "propose_steps", "changelog_entry", "issue_reply"]);
  const earlier = await runs.earlierLine(id);
  const review = earlier?.timeline.find(({ row }) => row === REVIEW);
  expect(earlier).toMatchObject({ id: "issue", parts_at: review?.end });
  await runs.openRun("issue");
  expect(await runs.earlierLine("issue")).toBeNull();
});

it("plays a try for each model, and stops one", async () => {
  const { runs, tries } = await page();
  const [small, large] = [
    await runs.tryStep("issue", REVIEW, on("molmo3:8b", NEW), YES),
    await runs.tryStep("issue", REVIEW, on("qwen4", NEW), YES),
  ];
  expect(tries.get(large)).toMatchObject({ status: "waits", doing: "waits", prompt: NEW });
  await vi.advanceTimersByTimeAsync(4_000);
  expect(tries.get(small)).toMatchObject({ status: "runs", doing: "deciding", came: { time: "3.7s", tokens: "308 t" } });
  await vi.advanceTimersByTimeAsync(6_000);
  expect(tries.get(small)).toMatchObject({ status: "done", came: { reply: { text: "Approved." } } });
  await vi.advanceTimersByTimeAsync(80_000);
  expect(tries.get(large)).toMatchObject({ status: "runs", doing: "writing", came: { is_part: true } });
  await runs.stopTry(large);
  await vi.advanceTimersByTimeAsync(80_000);
  expect(tries.get(large)?.status).toBe("stopped");
  await expect(runs.stopTry(large)).rejects.toThrow("has ended");
  await expect(runs.goOn("issue", REVIEW, { try: large }, YES)).rejects.toThrow("no reply");
  await runs.closeTry(large);
  expect((await runs.tries("issue")).map(({ id }) => id)).toEqual([small]);
});

it("starts no more than four at once, and nothing before a yes to what there is to say", async () => {
  const { runs } = await page();
  for (let nth = 0; nth < 4; nth++) await runs.tryStep("issue", REVIEW, on("qwen4"), YES);
  await expect(runs.tryStep("issue", REVIEW, on("qwen4"), YES)).rejects.toThrow("Four tries go already");
  const other = (await page("notes=yes")).runs;
  const { asks, notes } = await other.beforeTry("issue", REVIEW, on("qwen4"));
  await expect(other.tryStep("issue", REVIEW, on("qwen4"), YES)).rejects.toThrow(notes[0]!.text);
  await expect(other.goOn("issue", REVIEW, "nothing", YES)).rejects.toThrow(notes[0]!.text);
  await other.goOn("issue", REVIEW, "nothing", { ...YES, allow: asks });
});

it("keeps the prompt and the model in the text that is open", async () => {
  const { runs } = await page();
  const prompt = written.replace("Ask for one change, or approve it.", NEW);
  const kept = await runs.keep("issue", REVIEW, on(null, prompt), []);
  expect(kept).toEqual({
    files: [{ path: "issue.yml", text: issue.replace("Ask for one change, or approve it.", NEW) }],
    notes: [],
  });
  const changed = issue.replace("Ask for one change, or approve it.", "Look at it.");
  const other = await runs.keep("issue", REVIEW, on("qwen4", prompt), [{ path: "issue.yml", text: changed }]);
  expect(other.notes[0]).toContain("has changed since this run");
  expect(other.files[0]?.text).toContain("name: review\n            provider: ollama\n            model: qwen4\n");
});
