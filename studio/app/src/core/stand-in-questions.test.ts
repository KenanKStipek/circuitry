import { expect, test } from "vitest";
import { lookLikeTheCore, recordedForms } from "./stand-in-questions";

test("the stand-in looks at the recorded forms as the core does", async () => {
  const forms = await recordedForms();
  expect(forms.map(({ name }) => name)).toEqual(["release", "pull_request", "every_kind", "pages", "single", "own_answers"]);
  for (const form of forms) expect(lookLikeTheCore(form, form.draft), form.name).toEqual(form.looked);
});

test("a field is asked when an earlier answer makes it needed", async () => {
  const release = (await recordedForms())[0]!;
  const draft = [{ ...release.draft[0]!, chosen: [1] }, release.draft[1]!];
  expect(lookLikeTheCore(release, draft)).toEqual({
    asked: [true, true],
    problems: [{ field: 1, message: "needs an answer" }],
  });
});
