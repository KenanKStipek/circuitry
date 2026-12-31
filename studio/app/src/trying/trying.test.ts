import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toast } from "../kit/toast";
import type { BeforeStart, Core, OpenText, TryView } from "../core/core";
import { standInCore } from "../core/stand-in-core";
import { recordedTries } from "../core/stand-in-tries";
import { AS_IT_RAN, createTrying, withoutEnd, type TryingStart } from "./trying";

const RUN = "issue";
const REVIEW = "prime.triage.fix.iter_1.review";
const NEWER = "Approve it.\n{{prime.patch.value}}";

beforeEach(() => void vi.useFakeTimers({ now: Date.parse("2026-12-24T21:12:00Z") }));
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function open(address = "", answers: Partial<Core> = {}, saveUsed: TryingStart["saveUsed"] = async () => []) {
  await recordedTries();
  const core: Core = { ...standInCore(new URLSearchParams(address)), ...answers };
  const failed = vi.fn<(error: unknown) => void>();
  const change = vi.fn<(files: OpenText[]) => Promise<void>>(async () => {});
  const trying = createTrying({ core, failed, openTexts: () => [], saveUsed, change });
  await core.onRunNews(trying.hear);
  const pass = async (milliseconds = 0) => {
    await vi.advanceTimersByTimeAsync(milliseconds);
    await vi.dynamicImportSettled();
    flush();
  };
  expect(await trying.open(RUN, REVIEW)).toBe(true);
  await pass();
  return { trying, core, failed, change, pass };
}
const before = async (more: Partial<BeforeStart>) => ({ ...(await recordedTries()).before_try, ...more });

describe("a try", () => {
  it("begins with the text as it is now, and is told when it is over", async () => {
    const { trying, core, pass } = await open();
    const tryStep = vi.spyOn(core, "tryStep");
    expect(trying.changed()).toEqual({ prompt: null, model: null });
    trying.setText(NEWER);
    await trying.try({ provider: "ollama", model: "molmo3:8b" });
    await pass();
    // The lines at the end, which the editor doesn't show, are there again.
    const whole = trying.step()!.prompt!.text;
    const changed = { prompt: NEWER + whole.slice(withoutEnd(whole).length), model: { provider: "ollama", model: "molmo3:8b" } };
    expect(tryStep.mock.calls[0]!.slice(0, 3)).toEqual([RUN, REVIEW, changed]);
    expect(trying.chosen()).toBe(trying.tries()[0]!.id);
    expect(trying.told()).toBe("");
    await pass(60_000);
    expect(trying.tries()[0]!.status).toBe("done");
    expect(trying.told()).toMatch(
      /^The try with ollama \/ molmo3:8b, on this Mac is done after 3\.7s\. Does this review ask for a change\? no, go on$/,
    );
  });

  it("goes on with the model of the chosen column, and with the one that ran at the first", async () => {
    const { trying, pass } = await open("tries=yes");
    expect(trying.chosenTry()!.came.model).toBe("qwen4");
    expect(trying.changed().model).toEqual({ provider: "ollama", model: "qwen4" });
    trying.chooseBeside(-1);
    await pass();
    expect(trying.changed().model!.model).toBe("molmo3:8b");
    trying.chooseBeside(-5);
    await pass();
    expect([trying.chosen(), trying.changed().model]).toEqual([AS_IT_RAN, null]);
  });

  it("sends a prompt that has a file whole, for the file can be another one by now", async () => {
    const { step } = await recordedTries();
    const prompt = { ...step.prompt!, file: "prompts/review.md" };
    const { trying } = await open("", { tryStepOf: async () => ({ ...step, prompt }) });
    expect([trying.changed().prompt, trying.isEdited()]).toEqual([prompt.text, false]);
  });

  it("saves the files that it reads, and names those that aren't", async () => {
    const saveUsed = vi.fn<TryingStart["saveUsed"]>(async () => []);
    const tryStep = vi.fn<Core["tryStep"]>(async () => "try-1");
    const { trying } = await open("", { tryStep }, saveUsed);
    const nothing = { prompt: null, model: null };
    // Before it is opened, too: a prompt can be in a file.
    expect(saveUsed.mock.calls).toEqual([[{ try: { run: RUN, step: REVIEW, changed: nothing } }]]);
    trying.setText(NEWER);
    const changed = trying.changed();
    saveUsed.mockResolvedValueOnce(null);
    await trying.try();
    expect(saveUsed).toHaveBeenLastCalledWith({ try: { run: RUN, step: REVIEW, changed } });
    expect([tryStep.mock.calls.length, trying.asked()]).toEqual([0, null]);
    saveUsed.mockResolvedValueOnce(["prompts/tone.md"]);
    await trying.try();
    flush();
    expect(tryStep).not.toHaveBeenCalled();
    expect(trying.asked()).toMatchObject({ what: "try", unsaved: ["prompts/tone.md"] });
    await trying.startAsked();
    expect(tryStep).toHaveBeenCalledTimes(1);
  });

  it("keeps the text of each step until the app is closed", async () => {
    const { trying } = await open();
    trying.setText(NEWER);
    await trying.open(RUN, REVIEW);
    expect(trying.text()).toBe(NEWER);
    trying.setText(withoutEnd(trying.step()!.prompt!.text));
    flush();
    expect(trying.isEdited()).toBe(false);
  });

  it("asks first if there is something to say, and allows only what was shown", async () => {
    const first = await before({ asks: ["start:1"], notes: [{ key: "start:1", kind: "does", text: "it sends mail" }] });
    const beforeTry = vi.fn(async () => first);
    const tryStep = vi.fn<Core["tryStep"]>(async () => Promise.reject(new Error("the network too")));
    const { trying } = await open("", { beforeTry, tryStep });
    await trying.try();
    flush();
    expect(tryStep).not.toHaveBeenCalled();
    expect(trying.asked()).toMatchObject({ what: "try", before: first, problem: null });

    // The same is asked no second time: the error is told instead.
    await expect(trying.startAsked()).rejects.toThrow("the network too");
    expect(tryStep.mock.calls[0]![3].allow).toEqual(["start:1"]);
    // What is new is asked, with the reason.
    beforeTry.mockResolvedValue({ ...first, asks: ["start:1", "network"] });
    await trying.startAsked();
    flush();
    expect(trying.asked()).toMatchObject({ problem: "the network too", before: { asks: ["start:1", "network"] } });
  });

  it("that failed says why, and has no reply to go on with", async () => {
    const { trying, failed, core, pass } = await open("tries=yes&failed=yes");
    expect(trying.chosenTry()!.status).toBe("failed");
    expect(await trying.goOnWithReply(trying.chosen())).toBeNull();
    expect(String(failed.mock.calls[0]![0])).toContain("no reply");
    const news: TryView[] = [];
    await core.onRunNews(({ try: view }) => {
      if (view) news.push(view);
    });
    await trying.try();
    await pass(200_000);
    expect(news.at(-1)!.status).toBe("failed");
    expect(trying.told()).toMatch(/^The try with ollama \/ qwen4, on this Mac failed\. ollama: 500/);
  });

  it("of another step isn't among these", async () => {
    const { trying, pass } = await open("tries=yes");
    trying.hear({ try: { ...trying.tries()[0]!, id: "other", step: "prime.goal" } } as never);
    await pass();
    expect(trying.tries()).toHaveLength(2);
  });

  it("that is closed leaves its place to the next one", async () => {
    const { trying, pass } = await open("tries=yes");
    const [first, second] = trying.tries();
    trying.choose(first!.id);
    await pass();
    await trying.close(first!.id);
    await pass();
    expect([trying.tries().length, trying.chosen()]).toEqual([1, second!.id]);
    await trying.close(second!.id);
    await pass();
    expect(trying.chosen()).toBe(AS_IT_RAN);
  });

  it("isn't opened for a step that can't be tried", async () => {
    const said = vi.spyOn(toast, "error");
    const step = { ...(await recordedTries()).step, cannot: "The text of its document is gone" };
    const { trying } = await open();
    const other = createTrying({
      core: { ...standInCore(new URLSearchParams()), tryStepOf: async () => step },
      failed: () => {},
      openTexts: () => [],
      saveUsed: async () => [],
      change: async () => {},
    });
    expect(await other.open(RUN, REVIEW)).toBe(false);
    expect([other.step(), trying.step()?.step, said.mock.calls.length]).toEqual([null, REVIEW, 0]);
  });
});

describe("a run that goes on", () => {
  it("has the reply of the try that was pressed, whichever is chosen", async () => {
    const goOn = vi.fn<Core["goOn"]>(async () => "new");
    const { trying } = await open("tries=yes", { goOn });
    const [first, second] = trying.tries();
    expect(trying.chosen()).toBe(second!.id);
    expect(await trying.goOnWithReply(first!.id)).toBe("new");
    expect(goOn.mock.calls[0]![2]).toEqual({ try: first!.id });
  });

  it("saves the files that it reads before anything is said of it", async () => {
    const saveUsed = vi.fn<TryingStart["saveUsed"]>(async () => []);
    const beforeGoOn = vi.fn<Core["beforeGoOn"]>(async () => (await recordedTries()).before_go_on);
    const goOn = vi.fn<Core["goOn"]>(async () => "new");
    const { trying } = await open("tries=yes", { beforeGoOn, goOn }, saveUsed);
    saveUsed.mockResolvedValue(null);
    await trying.askGoOn(RUN, REVIEW, "review", null);
    expect(await trying.goOnWithReply(trying.chosen())).toBeNull();
    expect(saveUsed.mock.calls.slice(1)).toEqual([[{ go_on: RUN }], [{ go_on: RUN }]]);
    expect(beforeGoOn).not.toHaveBeenCalled();
    saveUsed.mockResolvedValue(["prompts/tone.md"]);
    expect(await trying.goOnWithReply(trying.chosen())).toBeNull();
    flush();
    expect(goOn).not.toHaveBeenCalled();
    expect(trying.asked()).toMatchObject({ what: "go-on", unsaved: ["prompts/tone.md"] });
    expect(await trying.startAsked()).toBe("new");
  });

  it("is told of what fits the latest choice, also when an earlier answer comes later", async () => {
    const said = async (text: string) => before({ notes: [{ key: text, kind: "does", text }], asks: [text] });
    const [again, own] = [await said("again"), await said("own")];
    const answers: ((before: BeforeStart) => void)[] = [];
    const beforeGoOn = vi.fn<Core["beforeGoOn"]>(async () => again);
    const { trying } = await open("", { beforeGoOn });
    await trying.askGoOn(RUN, REVIEW, "review", "One change");
    beforeGoOn.mockImplementation(() => new Promise((answer) => answers.push(answer)));
    const choices = [trying.chooseValue({ value: "mine" }), trying.chooseValue("nothing"), trying.chooseValue({ value: "mine" })];
    expect(beforeGoOn.mock.calls.slice(1).map(([, , value]) => value)).toEqual([{ value: "mine" }, "nothing", { value: "mine" }]);
    answers[2]!(own);
    answers[1]!(again);
    answers[0]!(again);
    await Promise.all(choices);
    flush();
    expect(trying.asked()?.before.asks).toEqual(["own"]);

    // Nor does one open the dialog again.
    const late = trying.chooseValue("nothing");
    trying.dontStart();
    answers[3]!(again);
    await late;
    flush();
    expect(trying.asked()).toBeNull();
  });
});

describe("a prompt that is kept", () => {
  it("goes into the document at once, or after a yes to what has changed there", async () => {
    const files = [{ path: "issue.yml", text: "new" }];
    const keep = vi.fn<Core["keep"]>(async () => ({ files, notes: [] }));
    const { trying, change } = await open("", { keep });
    await trying.keep();
    expect(keep).not.toHaveBeenCalled();
    trying.setText(NEWER);
    await trying.keep();
    expect(keep.mock.calls[0]![2]).toMatchObject({ model: null });
    expect(change.mock.calls).toEqual([[files]]);

    keep.mockResolvedValue({ files, notes: ["It has changed since"] });
    await trying.keep();
    flush();
    expect(change).toHaveBeenCalledTimes(1);
    expect(trying.keepAsked()?.notes).toEqual(["It has changed since"]);
    await trying.keepNow(files);
    flush();
    expect(change).toHaveBeenCalledTimes(2);
    expect(trying.keepAsked()).toBeNull();
  });

  it("says so when its file can't be opened after the yes", async () => {
    const { trying, change, failed } = await open();
    const why = new Error("issue.yml isn't there any more");
    change.mockRejectedValue(why);
    await trying.keepNow([{ path: "issue.yml", text: "new" }]);
    expect(failed).toHaveBeenCalledWith(why);
  });

  it("says why it can't be", async () => {
    const why = new Error("learn/review belongs to a library");
    const { trying, change, failed } = await open("", { keep: async () => Promise.reject(why) });
    trying.setText(NEWER);
    await trying.keep();
    expect(failed).toHaveBeenCalledWith(why);
    expect(change).not.toHaveBeenCalled();
  });
});
