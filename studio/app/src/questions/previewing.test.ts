import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import type { Core, FormPreview } from "../core/core";
import { lookLikeTheCore, recordedForms } from "../core/stand-in-questions";
import { createPreviewing } from "./previewing";

const PULL = { path: "a.yml", text: "1", step: "effects[1]" };

/** What the core says of each text. */
async function begin(texts: (form: FormPreview) => Record<string, FormPreview | null>) {
  const recorded = (await recordedForms()).find(({ name }) => name === "pull_request")!;
  const { form, draft, looked } = recorded;
  const all = texts({ form, draft, looked, problems: [], is_open: false });
  const previewForm = vi.fn<Core["previewForm"]>(async (_path, text, _step, tried) => {
    const found = all[text] ?? null;
    return found?.form && tried ? { ...found, draft: tried, looked: lookLikeTheCore(recorded, tried) } : found;
  });
  const failed = vi.fn();
  const previewing = createPreviewing({ core: { previewForm } as unknown as Core, failed });
  const look = async (...given: Parameters<typeof previewing.look>) => {
    previewing.look(...given);
    for (let turn = 0; turn < 20; turn++) await Promise.resolve();
    flush();
  };
  return { previewing, look, failed };
}
const longer = (form: FormPreview): FormPreview => ({ ...form, form: { ...form.form!, title: "Another title" } });

test("what somebody tries stays while they write on, as long as the fields are the same", async () => {
  const other = (form: FormPreview): FormPreview => ({
    ...form,
    form: { ...form.form!, fields: form.form!.fields.map((field) => ({ ...field, name: `${field.name}_2` })) },
  });
  const { previewing, look } = await begin((form) => ({ 1: form, 2: form, 3: longer(form), 4: other(form) }));
  await look(PULL);
  const first = previewing.shown()!.state!;
  first.change(1, { text: "Mine" });
  // The same form is the same on the page, with its focus.
  await look({ ...PULL, text: "2" });
  expect(previewing.shown()!.state).toBe(first);
  await look({ ...PULL, text: "3" });
  expect(previewing.shown()!.state).not.toBe(first);
  expect([previewing.shown()!.state!.form.title, previewing.shown()!.state!.draft()[1]!.text]).toEqual(["Another title", "Mine"]);
  await look({ ...PULL, text: "4" });
  expect(previewing.shown()!.state!.draft()[1]!.text).not.toBe("Mine");
});

test("a new default is shown when nobody has tried anything", async () => {
  const { previewing, look } = await begin((form) => ({
    1: form,
    2: { ...form, draft: form.draft.with(1, { ...form.draft[1]!, text: "A new default" }) },
  }));
  await look(PULL);
  await look({ ...PULL, text: "2" });
  expect(previewing.shown()!.state!.draft()[1]!.text).toBe("A new default");
});

test("a form with mistakes says them, and comes back once they are gone", async () => {
  const problems = ["fields.what.options: is empty"];
  const { previewing, look } = await begin((form) => ({ 1: form, 2: { ...form, form: null, draft: [], problems } }));
  await look(PULL);
  await look({ ...PULL, text: "2" });
  expect(previewing.shown()).toMatchObject({ state: null, problems });
  await look(PULL);
  expect(previewing.shown()).toMatchObject({ problems: [] });
  expect(previewing.shown()!.state).not.toBeNull();
});

test("half a line that can’t be read leaves the form of a step that asks, and another step has none", async () => {
  const { previewing, look, failed } = await begin((form) => ({ 1: form }));
  await look(PULL, true);
  await look({ ...PULL, text: "half" }, true);
  expect(previewing.shown()?.state).toBeTruthy();
  await look({ ...PULL, text: "half" }, false);
  expect(previewing.shown()).toBeNull();
  await look(PULL, true);
  await look({ ...PULL, step: "effects[2]", text: "half" }, true);
  expect(previewing.shown()).toBeNull();
  await look(PULL, true);
  await look(null);
  expect(previewing.shown()).toBeNull();
  expect(failed).not.toHaveBeenCalled();
});
