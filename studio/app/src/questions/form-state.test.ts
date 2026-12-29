import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import type { FieldDraft, LookedAt } from "../core/core";
import { lookLikeTheCore, recordedForms } from "../core/stand-in-questions";
import { answerText, choose, createFormState, moved, pagesOf, writeOwn } from "./form-state";
import { beginningOf, isPlain } from "./long-text";

const formNamed = async (name: string) => (await recordedForms()).find((form) => form.name === name)!;

async function begin(name: string, write?: (draft: FieldDraft[]) => Promise<LookedAt>) {
  const recorded = await formNamed(name);
  const failed = vi.fn();
  const look = async (draft: FieldDraft[]) => lookLikeTheCore(recorded, draft);
  return { recorded, failed, state: createFormState({ ...recorded, write: write ?? look, failed }) };
}

test("a problem is said at its field only after somebody was there", async () => {
  const { state } = await begin("single");
  expect(state.looked().problems).toHaveLength(1);
  expect(state.problem(0)).toBeNull();
  expect(await state.next()).toBe(false);
  flush();
  expect(state.problem(0)).toBe("needs an answer");
  expect(state.toField()).toEqual({ field: 0 });
  state.choose(0, 1);
  await state.tell();
  flush();
  expect(state.problem(0)).toBeNull();
  expect(await state.next()).toBe(true);
});

test("what the core said of an older text never counts over a newer one", async () => {
  const answers: ((looked: LookedAt) => void)[] = [];
  const seen: string[] = [];
  const { state } = await begin("single", (draft) => {
    seen.push(draft[0]!.chosen.join());
    return new Promise((answer) => answers.push(answer));
  });
  state.choose(0, 0);
  state.choose(0, 1);
  state.choose(0, 2);
  const all = state.tell();
  answers.shift()!({ asked: [true], problems: [{ field: 0, message: "older" }] });
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  answers.shift()!({ asked: [true], problems: [] });
  await all;
  flush();
  expect(seen).toEqual(["0", "2"]);
  expect(state.looked().problems).toEqual([]);
});

test("typing is looked at after a pause, and at once when it is needed", async () => {
  vi.useFakeTimers();
  const write = vi.fn(async () => ({ asked: [true, true], problems: [] }));
  const { state } = await begin("pull_request", write);
  state.change(1, { text: "a" }, true);
  state.change(1, { text: "ab" }, true);
  expect(write).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(200);
  expect(write).toHaveBeenCalledTimes(1);
  state.change(1, { text: "abc" }, true);
  await state.tell();
  expect(write).toHaveBeenCalledTimes(2);
  state.stop();
  state.change(1, { text: "abcd" }, true);
  await vi.advanceTimersByTimeAsync(200);
  expect(write).toHaveBeenCalledTimes(2);
  vi.useRealTimers();
});

test("the pages go one after the other, to a last look at all answers", async () => {
  const { state } = await begin("pages");
  expect(state.pages.map(({ name, fields }) => [name, fields])).toEqual([
    ["Place", [0]],
    ["Time", [1, 2]],
    ["The Rest", [3]],
  ]);
  await state.next();
  flush();
  expect([state.page(), state.problem(0)]).toEqual([0, "needs an answer"]);
  state.choose(0, 1);
  for (const page of [1, 2, 3]) {
    expect(await state.next()).toBe(false);
    flush();
    expect(state.page()).toBe(page);
  }
  expect(state.isLast()).toBe(true);
  expect(await state.next()).toBe(true);
  state.back();
  flush();
  expect(state.page()).toBe(2);
});

test("a form without pages has one", async () => {
  expect(pagesOf((await formNamed("release")).form.fields)).toEqual([{ name: "", fields: [0, 1] }]);
});

test("what is chosen: one, several in the order of the options, or in an order of one’s own", async () => {
  const { form, draft } = await formNamed("every_kind");
  const at = (name: string) => form.fields.findIndex((field) => field.name === name);
  const pick = (name: string, chosen: number[], place: number) =>
    choose(form.fields[at(name)]!, { ...draft[at(name)]!, chosen, own: ["mine"] }, place);
  expect(pick("level", [0], 1)).toMatchObject({ chosen: [1], own: ["mine"] });
  expect(pick("tags", [2], 0)).toMatchObject({ chosen: [0, 2], own: ["mine"] });
  expect(pick("tags", [0, 2], 0)).toMatchObject({ chosen: [2] });
  expect(pick("order", [2], 0)).toMatchObject({ chosen: [2, 0] });
  expect(answerText(form.fields[at("order")]!, { text: "", chosen: [2, 0], own: [], yes: null })).toBe("third, first");
  expect(answerText(form.fields[at("sure")]!, draft[at("sure")]!)).toBe("yes");
  expect(moved([1, 2, 3], 1, 1)).toEqual([2, 1, 3]);
  expect(moved([1, 2, 3], 3, 1)).toEqual([1, 2, 3]);
  expect(moved([1, 2, 3], 3, -2)).toEqual([3, 1, 2]);
});

test("the answers of one’s own have the places after the options", async () => {
  const { form, draft } = await formNamed("own_answers");
  const [topics, steps] = form.fields;
  expect(answerText(topics!, draft[0]!)).toBe("errors, limits");
  expect(answerText(steps!, draft[1]!)).toBe("lint, build");
  // One of them is written anew, another is added, and one is let go of.
  let now = writeOwn(topics!, draft[0]!, 1, "speed");
  now = choose(topics!, writeOwn(topics!, now, 2, "size"), 0);
  expect(answerText(topics!, now)).toBe("install, errors, speed, size");
  expect(answerText(topics!, choose(topics!, now, 2))).toBe("install, speed, size");
  expect(answerText(steps!, writeOwn(steps!, draft[1]!, 0, "format"))).toBe("format, build");
  expect(answerText(steps!, { ...draft[1]!, chosen: moved(draft[1]!.chosen, 2, 1) })).toBe("build, lint");
});

test("a long text begins with a few lines, and one long line with a part of it", () => {
  const lines = Array.from({ length: 25 }, (_, at) => `line ${at + 1}`).join("\n");
  expect(beginningOf(lines).said).toBe("8 of 25 lines");
  expect(beginningOf(lines).text.split("\n")).toHaveLength(8);
  expect(beginningOf("a\nb").said).toBeNull();
  expect(beginningOf("a".repeat(200_000)).said).toBe("The first 1200 of 200,000 characters");
});

test("code and patches are shown as they are, and Markdown as Markdown", async () => {
  expect(isPlain((await formNamed("pull_request")).form.details!)).toBe(true);
  expect(isPlain((await formNamed("release")).form.details!)).toBe(false);
  expect(isPlain("diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b")).toBe(true);
  expect(isPlain("Look:\n\n```\n    a\n```")).toBe(false);
  expect(isPlain("- one\n    - two")).toBe(false);
  expect(isPlain("| a | b |\n| --- | --- |\n| 1 | 2 |")).toBe(false);
  expect(isPlain("A sentence that goes on\nin the next line.")).toBe(false);
  expect(isPlain("name: a\nsize: 3\nkind: b")).toBe(true);
  expect(isPlain("a\n".repeat(20_000))).toBe(true);
});
