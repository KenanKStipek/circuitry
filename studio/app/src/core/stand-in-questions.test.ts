import { expect, test } from "vitest";
import { lookLikeTheCore, recordedForms } from "./stand-in-questions";

test("the stand-in looks at the recorded forms as the core does", async () => {
  const forms = await recordedForms();
  expect(forms.map(({ name }) => name)).toEqual(["release", "pull_request", "every_kind", "pages", "single", "own_answers"]);
  for (const form of forms) expect(lookLikeTheCore(form, form.draft), form.name).toEqual(form.looked);
});

test("an answer of one's own without a text is no entry of a list", async () => {
  const forms = await recordedForms();
  const own = forms.find(({ name }) => name === "own_answers")!;
  const form = { ...own.form, fields: own.form.fields.map((field) => ({ ...field, max: 2 })) };
  const looked = (texts: string[]) => {
    const draft = own.draft.with(0, { ...own.draft[0]!, chosen: [2, 3, 4], own: texts });
    return lookLikeTheCore({ ...own, form }, draft).problems;
  };
  expect(looked(["errors", "", "speed"])).toEqual([]);
  expect(looked(["errors", "limits", "speed"])).toEqual([{ field: 0, message: "takes at most 2, not 3" }]);
});

test("a field is asked when an earlier answer makes it needed", async () => {
  const release = (await recordedForms())[0]!;
  const draft = [{ ...release.draft[0]!, chosen: [1] }, release.draft[1]!];
  expect(lookLikeTheCore(release, draft)).toEqual({
    asked: [true, true],
    problems: [{ field: 1, message: "needs an answer" }],
  });
});
