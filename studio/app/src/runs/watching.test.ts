import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Core, Questions, RunNews } from "../core/core";
import { askedElsewhere } from "../core/stand-in-questions";
import { recordedRuns } from "../core/stand-in-runs";
import { standInCore } from "../core/stand-in-core";
import { recordedTries, WENT_ON } from "../core/stand-in-tries";
import { createWatching } from "./watching";
import { QWEN } from "../test/run-model";

const BEGUN = Date.parse("2026-12-24T21:09:43.508Z");
beforeEach(() => void vi.useFakeTimers({ now: BEGUN }));
afterEach(() => void vi.useRealTimers());

const cores = new WeakMap<object, Core>();
const standInOf = (watching: object) => cores.get(watching)!;
/** What a core tells its news to. */
const listeners = new WeakMap<Core, (news: RunNews) => void>();

async function watch(address = "", core: Partial<Core> = {}) {
  await recordedRuns();
  const failed = vi.fn<(error: unknown) => void>();
  const standIn = standInCore(new URLSearchParams(address));
  const onRunNews: Core["onRunNews"] = (hear) => {
    listeners.set(all, hear);
    return standIn.onRunNews(hear);
  };
  const all: Core = { ...standIn, onRunNews, ...core };
  const watching = createWatching({ core: all, failed });
  await watching.begin();
  const pass = async (milliseconds: number) => {
    await vi.advanceTimersByTimeAsync(milliseconds);
    // The recording is read as a module, and what is asked for may ask for more.
    for (let turn = 0; turn < 5; turn++) {
      await vi.dynamicImportSettled();
      await vi.advanceTimersByTimeAsync(0);
    }
    flush();
  };
  const start = async () => {
    await watching.start("issue.yml", [], { label: null, engine: null, allow: [] });
    await pass(0);
  };
  cores.set(watching, all);
  return { watching, failed, pass, start };
}

it("follows the work of a run, and stops when somebody selects a step", async () => {
  const { watching, pass, start } = await watch();
  await start();
  await pass(37_500);
  expect(watching.selected()).toEqual({ step: "effects[1].then[0].body[1]", row: "prime.triage.fix.iter_1.review" });
  expect(watching.detail()?.names).toEqual(["triage", "fix", "pass 2", "review"]);
  expect(watching.detail()?.is_part).toBe(true);

  watching.select("effects[0]");
  await pass(10_000);
  expect(watching.following()).toBe(false);
  expect(watching.selected()?.row).toBe("prime.goal");
  expect(watching.detail()?.names).toEqual(["goal"]);

  watching.toggleFollowing();
  await pass(0);
  expect(watching.selected()?.row).toBe("prime.triage.fix.iter_2.patch");
});

it("keeps what didn't change, so that its part of the page stays as it is", async () => {
  const { watching, pass, start } = await watch();
  await start();
  await pass(33_000);
  const before = watching.run()!;
  await pass(5_000);
  const after = watching.run()!;
  expect(after).not.toBe(before);
  expect(after.decisions).toBe(before.decisions);
  const changed = after.steps.filter((row, at) => row !== before.steps[at]);
  expect(changed.map(({ id }) => id)).toEqual(["prime.triage.fix.iter_1.review"]);
});

it("has a clock that goes with a run, and rests when it is over", async () => {
  const { watching, pass, start } = await watch();
  await start();
  await pass(12_300);
  expect(watching.since(watching.run()!.run.started)).toBe(12_300);
  await pass(80_000);
  expect(watching.run()?.run.status).toBe("ended");
  expect(vi.getTimerCount()).toBe(0);
});

it("tells a decision, and not every token", async () => {
  const { watching, pass, start } = await watch();
  await start();
  await pass(5_000);
  expect(watching.told()).toBe("");
  await pass(500);
  expect(watching.told()).toBe("triage → then · “yes”");
  await pass(10_000);
  expect(watching.told()).toBe("triage → then · “yes”");
});

it("tells once that a model has been silent, and again of the next silence", async () => {
  const { watching, pass, start } = await watch("silent=yes");
  await start();
  await pass(36_000);
  const review = () => watching.run()!.steps.find(({ id }) => id === "prime.triage.fix.iter_1.review")!;
  const since = review().silent_since!;
  const before = watching.told();
  await pass(since + 29_000 - 36_000);
  expect(watching.told()).toBe(before);
  await pass(2_000);
  expect(watching.told()).toBe("review: nothing from its model for a while");
  // It isn't told a second time: what else is told stays.
  const other = { ...watching.run()!, story: [...watching.run()!.story] };
  other.story.push({ ...other.story[0]!, id: "later", sign: "decision", text: "something else" });
  const change = { id: other.run.id, run: null, steps: null, passes: null, decisions: null, written: null, timeline: null };
  const hear = (news: Partial<RunNews>) => listeners.get(standInOf(watching))!(news as RunNews);
  hear({ run_change: { ...change, story: { gone: [], put: [{ after: other.story.at(-2)!.id, item: other.story.at(-1)! }] } } });
  await pass(60_000);
  expect(watching.told()).toBe("something else");
  // A word, and then nothing again.
  const word = { ...review(), silent_since: since + 91_000 };
  const at = watching.run()!.steps.findIndex(({ id }) => id === word.id);
  const after = watching.run()!.steps[at - 1]!.id;
  hear({ run_change: { ...change, story: null, steps: { gone: [], put: [{ after, item: word }] } } });
  await pass(29_000);
  expect(watching.told()).toBe("something else");
  await pass(2_000);
  expect(watching.told()).toBe("review: nothing from its model for a while");
});

/** A document with nothing to ask. */
const none = {
  needs: [],
  settings: [],
  library: [],
  allowed: [],
  not_found: [],
  not_read: [],
  not_fetched: [],
  must_fetch: false,
  asks: [],
  unsupported: [],
  error: null,
  inputs: [],
  last: {},
  model: QWEN,
};

it("asks before a run that needs something or takes an input, and else starts it", async () => {
  const { watching, pass } = await watch("", { beforeRun: async () => none });
  expect(await watching.beginRun("issue.yml")).toBe(true);

  const other = await watch("needs=yes");
  expect(await other.watching.beginRun("issue.yml")).toBe(false);
  await pass(0);
  expect(other.watching.asked()?.before.needs.map(({ word }) => word)).toEqual(["shell", "network"]);
  expect(other.watching.run()).toBeNull();
});

it("shows a run before it starts when somebody wants to see it, and once when its prompts go somewhere else", async () => {
  const { watching, pass } = await watch("", { beforeRun: async () => ({ ...none, model: QWEN }) });
  expect(await watching.beginRun("issue.yml", true)).toBe(false);
  await pass(0);
  expect(watching.asked()?.isWanted).toBe(true);

  const model = { ...QWEN, leaves: "Its prompts go to Anthropic, through pi" };
  const far = await watch("", { beforeRun: async () => ({ ...none, model }) });
  expect(await far.watching.beginRun("issue.yml")).toBe(false);
  await pass(0);
  expect(far.watching.asked()?.isWanted).toBe(false);
});

it("asks for the document again when more is known of the steps in it", async () => {
  const { watching, pass } = await watch();
  const runDocument = vi.spyOn(standInOf(watching), "runDocument");
  const hear = listeners.get(standInOf(watching))!;
  await watching.start("issue.yml", [], { label: null, engine: null, allow: [] });
  await pass(100);
  expect(runDocument).toHaveBeenCalledTimes(1);
  const { run } = watching.run()!;
  const nothing = { steps: null, passes: null, decisions: null, written: null, story: null, timeline: null };
  const change = (document_reads: number) => hear({ run_change: { ...nothing, id: run.id, run: { ...run, document_reads } } });
  change(run.document_reads);
  await pass(0);
  expect(runDocument).toHaveBeenCalledTimes(1);
  change(run.document_reads + 1);
  await pass(0);
  expect(runDocument).toHaveBeenCalledTimes(2);
});

it("can only stop a run that the Studio started", async () => {
  const { watching, pass, start } = await watch();
  await watching.open("failed");
  await pass(0);
  expect(watching.canStop()).toBe(false);
  await start();
  expect(watching.canStop()).toBe(true);
  await watching.stop();
  await pass(0);
  expect(watching.run()?.run.status).toBe("stopped");
  expect(watching.canStop()).toBe(false);
});

it("drops the answer about a step that isn't selected any more", async () => {
  let answer: (nothing: null) => void = () => {};
  const runStep = vi.fn<Core["runStep"]>(async () => null).mockImplementationOnce(() => new Promise((done) => (answer = done)));
  const { watching, pass } = await watch("", { runStep });
  await watching.open("issue");
  watching.select("effects[0]");
  watching.select("effects[1]");
  answer(null);
  await pass(0);
  // The one in between was never asked for.
  expect(runStep.mock.calls.map(([, row]) => row)).toEqual(["prime.triage.follow_up.inner.propose_steps", "prime.triage"]);
});

it("shows an answer about the selected step while newer news come", async () => {
  const { runs } = await recordedRuns();
  const step = runs["issue"]!.steps["prime.goal"]!;
  const runStep: Core["runStep"] = (_run, id) =>
    new Promise((done) => setTimeout(() => done(id === "prime.goal" ? step : null), 300));
  let hear: Parameters<Core["onRunNews"]>[0] = () => {};
  const { watching, pass } = await watch("", { runStep, onRunNews: async (it) => void (hear = it), openRun: async () => {} });
  const view = structuredClone(runs["issue"]!.last);
  const row = view.steps.find(({ id }) => id === "prime.goal")!;
  hear({ run: { ...view, run: { ...view.run, status: "running" } } });
  watching.select("effects[0]");
  for (let at = 0; at < 10; at++) {
    const nothing = { passes: null, decisions: null, written: null, story: null, timeline: null };
    const item = { ...row, status: "running" as const, tokens: `${at}` };
    hear({ run_change: { id: view.run.id, run: null, steps: { gone: [], put: [{ after: null, item }] }, ...nothing } });
    await pass(100);
  }
  expect(watching.detail()?.names).toEqual(["goal"]);
});

it("leaves the selection where it is when the same run is opened again", async () => {
  const { watching, pass, start } = await watch();
  await start();
  await pass(20_000);
  watching.select("effects[0]");
  await watching.open("issue");
  await pass(0);
  expect(watching.following()).toBe(false);
  expect(watching.selected()?.row).toBe("prime.goal");
});

it("shows the value written last in the Store, until somebody selects one", async () => {
  const { watching, pass, start } = await watch();
  await start();
  watching.showStore(true);
  await pass(12_000);
  expect(watching.selectedValue()).toBe("prime.triage.fix.iter_0.patch");
  const before = watching.values()!.rows;
  await pass(7_000);
  expect(watching.selectedValue()).toBe("prime.triage.fix.iter_0.review");
  expect(watching.value()?.names.at(-1)).toBe("review");
  // The line of a value that didn't change stays the same object.
  expect(watching.values()!.rows.find(({ id }) => id === "prime.goal")).toBe(before.find(({ id }) => id === "prime.goal"));

  watching.selectValue("prime.goal");
  await pass(22_000);
  expect(watching.following()).toBe(false);
  expect(watching.value()?.names).toEqual(["goal"]);
  watching.toggleFollowing();
  await pass(0);
  expect(watching.selectedValue()).toBe("prime.triage.fix.iter_1.review");
});

it("shows the value of the step that was selected in the Flow, and searches whole values", async () => {
  const { watching, pass } = await watch();
  await watching.open("issue");
  await pass(0);
  watching.select("effects[1].then[0].body[1]", "prime.triage.fix.iter_1.review");
  watching.showStore(true);
  await pass(0);
  expect(watching.value()?.names).toEqual(["triage", "fix", "pass 2", "review"]);
  watching.searchFor("arabic-indic");
  await pass(0);
  const found = watching.values()!.rows.filter(({ is_group }) => !is_group);
  expect(found.map(({ id }) => id)).toEqual(["prime.triage.fix.iter_1.review"]);
  // Another run is searched for something else.
  await watching.open("lanes");
  await pass(0);
  expect(watching.search()).toBe("");
  expect(watching.values()!.count).toBe(23);
});

describe("a run that goes on in another", () => {
  const REVIEW = "prime.triage.fix.iter_1.review";
  const options = { label: null, engine: null, allow: [] };

  it("knows that one, and what the step was there", async () => {
    const { watching, pass } = await watch();
    await recordedTries();
    const id = await standInOf(watching).goOn("issue", REVIEW, { value: "Approve." }, options);
    await watching.openOwn(id);
    await pass(0);
    expect(watching.earlier()?.id).toBe("issue");
    expect(watching.earlierName()).toBe(watching.earlier()!.name);
    expect(watching.asItRan()?.reply?.text).toContain("One change");
    await watching.open("issue");
    await pass(0);
    expect([watching.earlier(), watching.asItRan()]).toEqual([null, null]);
  });

  it("has its name without its files", async () => {
    const { watching, pass } = await watch("", { earlierLine: async () => null });
    await recordedTries();
    await watching.openOwn(await standInOf(watching).goOn("issue", REVIEW, "nothing", options));
    await pass(0);
    expect([watching.earlier(), watching.earlierName()]).toEqual([null, "pebbly-larch"]);
  });

  it("has the step with the new value selected as soon as it is there, unless somebody was faster", async () => {
    const { watching, pass } = await watch();
    await recordedTries();
    await watching.openOwn(await standInOf(watching).goOn("issue", REVIEW, { value: "Approve." }, options));
    watching.selectOnceThere(WENT_ON, REVIEW);
    await pass(5_000);
    expect([watching.selected()?.row, watching.following()]).toEqual([REVIEW, false]);

    await watching.openOwn(await standInOf(watching).goOn("issue", REVIEW, { value: "Approve." }, options));
    await pass(0);
    watching.selectOnceThere(WENT_ON, "prime.triage.follow_up");
    watching.select("effects[0]");
    await pass(9_000);
    expect(watching.selected()?.row).toBe("prime.goal");
  });
});

describe("a run that asks a person", () => {
  const options = { label: null, engine: null, allow: [] };
  const begin = async () => {
    const opened = await watch("asks=yes");
    await opened.watching.start("release.yml", [], options);
    await opened.pass(0);
    return opened;
  };
  /** Until it waits at another question than that. */
  const waits = async ({ watching, pass }: Awaited<ReturnType<typeof watch>>, before: string | null = null) => {
    const asked = () => watching.run()!.steps.find(({ status }) => status === "asks")?.question?.id ?? null;
    for (let turn = 0; turn < 200 && (asked() === null || asked() === before); turn++) await pass(20);
    expect(asked()).not.toBeNull();
    return asked()!;
  };
  /** A field that somebody types into. */
  const typing = (type = "text") => {
    const field = document.body.appendChild(Object.assign(document.createElement("input"), { type }));
    field.focus();
    return field;
  };

  it("selects its question when it begins to wait, also when nobody follows it", async () => {
    const opened = await begin();
    const { watching } = opened;
    watching.select("effects[0]");
    const id = await waits(opened);
    expect([watching.question(), watching.isNewQuestion(id)]).toEqual([id, true]);
  });

  it("selects a question that the drawing has no step for at the nearest one, with its form", async () => {
    const inUsed = (news: RunNews): RunNews => {
      const steps = news.run_change?.steps;
      if (!steps) return news;
      // As that of a document that a step in a model's plan uses.
      const put = steps.put.map((it) => ({ ...it, item: { ...it.item, id: `prime.used.${it.item.id}`, step: null } }));
      const around = { ...put[0]!.item, id: "prime.used", step: "effects[0]", status: "running" as const, question: null };
      return { run_change: { ...news.run_change!, steps: { ...steps, put: [{ after: null, item: around }, ...put] } } };
    };
    const standIn = standInCore(new URLSearchParams("asks=yes"));
    const onRunNews: Core["onRunNews"] = (hear) => standIn.onRunNews((news) => hear(inUsed(news)));
    const opened = await watch("", { ...standIn, onRunNews });
    await opened.watching.start("release.yml", [], options);
    const id = await waits(opened);
    expect(opened.watching.question()).toBe(id);
    expect(opened.watching.selected()?.step).toBe("effects[0]");
  });

  it.each(["text", "radio"])(
    "doesn’t select a question while somebody is at a field (%s), and does when they are done",
    async (type) => {
      const opened = await begin();
      const { watching, pass } = opened;
      watching.select("effects[0]");
      const field = typing(type);
      const id = await waits(opened);
      expect(watching.question()).toBeNull();
      field.remove();
      // With the next news of the run.
      await watching.open(watching.run()!.run.id);
      await pass(0);
      expect(watching.question()).toBe(id);
    },
  );

  it("selects each question once: who goes away from it stays away", async () => {
    const opened = await begin();
    const { watching, pass } = opened;
    await waits(opened);
    watching.select("effects[0]");
    await watching.open(watching.run()!.run.id);
    await pass(0);
    expect(watching.question()).toBeNull();
  });

  it("has a clock that goes as long as a question waits, whatever is open", async () => {
    const opened = await begin();
    const { watching, pass } = opened;
    await waits(opened);
    const then = watching.clock();
    await watching.open("issue");
    await pass(1_000);
    expect(watching.clock() - then).toBeGreaterThanOrEqual(900);
  });
});

it("keeps the questions of the news that overtake the reply about them", async () => {
  const [line] = (await askedElsewhere()).map(({ line }) => line);
  let hear: (news: RunNews) => void = () => {};
  const core = {
    ...standInCore(new URLSearchParams()),
    onRunNews: async (listener: typeof hear) => void (hear = listener),
    questions: async () => {
      hear({ questions: { questions: [line!], answered: [], trouble: null } });
      return { questions: [], answered: [], trouble: null };
    },
  };
  const heardQuestions = vi.fn<(questions: Questions) => void>();
  const watching = createWatching({ core, failed: vi.fn(), heardQuestions });
  await watching.begin();
  flush();
  expect(heardQuestions.mock.calls.map(([{ questions }]) => questions.map(({ id }) => id))).toEqual([[line!.id]]);
  expect(watching.line()).toBe(line!.id);
});
