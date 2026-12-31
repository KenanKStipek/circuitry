import { describe, expect, it } from "vitest";
import { EXAMPLE_RUNS } from "../drawing/example-runs";
import { recordedMoment } from "../test/recorded-moment";
import { overlayOf, placeOfRow, placeOfWork } from "./on-document";

const at = async (name: string, now?: number) => {
  const { outline, view } = await recordedMoment(name, now);
  return { overlay: overlayOf(outline, view, now ?? 0), work: placeOfWork(view) };
};

const FIX = "effects[1].then[0]";
const PLAN = "effects[1].then[1]";

describe("a run on its document", () => {
  // The moments of the pictures in studio/design, which are of this run.
  it.each([
    ["review", 37_500],
    ["ended", undefined],
  ] as const)("is as in the picture: %s", async (moment, now) => {
    const { overlay } = await at("issue", now);
    const { steps, passes, written } = EXAMPLE_RUNS[moment];
    // What the pictures don't show, for it is in the frames or not there yet, is only in the tooltip.
    for (const [id, look] of Object.entries(steps)) {
      if (id === "effects[1].then[1]" || id === FIX) expect(overlay.steps[id]?.status).toBe(look.status);
      else expect([id, overlay.steps[id]]).toEqual([id, look]);
    }
    expect(overlay.passes).toEqual(passes);
    expect(overlay.written).toEqual(written);
  });

  it("has the steps of a plan as soon as the model wrote them", async () => {
    const { overlay } = await at("issue", 68_600);
    expect(overlay.written[PLAN]?.map(({ name }) => name)).toEqual(["changelog_entry", "issue_reply", "release_note"]);
    expect(overlay.steps[`${PLAN}/issue_reply`]).toEqual({ status: "waiting", line: "checked" });
    expect(overlay.steps[`${PLAN}.effects[0]`]).toEqual({ status: "done" });
  });

  it("waits again for each step when the next pass begins", async () => {
    const { overlay } = await at("issue", 30_000);
    expect(overlay.steps[`${FIX}.body[0]`]?.status).toBe("running");
    expect(overlay.steps[`${FIX}.body[1]`]).toEqual({ status: "waiting" });
    expect(overlay.steps[`${FIX}.while`]).toEqual({ status: "waiting" });
  });

  it("shows a failure, and one that was handled", async () => {
    expect((await at("failed")).overlay.steps["effects[1].effects[1]"]).toEqual({ status: "failed", line: "failed · 0.0s" });
    expect((await at("handled")).overlay.steps["effects[1]"]).toEqual({ status: "handled", line: "failed, handled · 0.0s" });
  });

  it("knows the answers of steps without a name, and of a loop that asks first", async () => {
    const { overlay } = await at("nested");
    expect(overlay.steps["effects[0].body[0].body[1]"]).toEqual({ status: "done", line: "if", answer: "true" });
    expect(overlay.steps["effects[0].while"]).toEqual({ status: "done", answer: "false" });
  });
});

describe("the steps of a used document", () => {
  /** `goal` uses a document with one step, `ask`, which the drawing may not know. */
  const used = async (now?: number) => {
    const { outline, view } = await recordedMoment("issue", now);
    const [goal, ...others] = outline.steps;
    const ask = { ...goal!, document_path: "effects[0].use.effects[0]", state_path: null, uses: null, steps: [] };
    const uses = { by: "path" as const, document: goal!.name! };
    const row = view.steps.find(({ id }) => id === "prime.goal")!;
    const inside = { ...row, id: "prime.goal.ask", name: "ask", depth: row.depth + 1, step: null };
    return { outline: { ...outline, steps: [{ ...goal!, uses, steps: [ask] }, ...others] }, view, row, ask, inside };
  };

  it("are at the nearest step that the drawing has", async () => {
    const { view, row, inside } = await used();
    const deeper = { ...inside, id: "prime.goal.ask.iter_0.which" };
    const all = { ...view, steps: [row, inside, deeper] };
    for (const id of [inside.id, deeper.id]) expect(placeOfRow(all, id)).toEqual({ step: "effects[0]", row: id });
    expect(placeOfRow(all, "prime.gone")).toBeNull();
    const asks = {
      ...view,
      steps: [
        { ...row, status: "running" as const },
        { ...inside, status: "asks" as const },
      ],
    };
    expect(placeOfWork(asks)).toEqual({ step: "effects[0]", row: inside.id });
  });

  it("have the state of their row, and are said to be the earlier run's where only that has them", async () => {
    const { outline, view, row, ask, inside } = await used();
    const look = (steps: typeof view.steps) => overlayOf(outline, { ...view, steps }, 0).steps[ask.document_path];
    expect(look([row, { ...inside, step: ask.document_path, status: "done" }])?.status).toBe("done");
    expect(look([{ ...row, is_reused: true }])).toEqual({ status: "skipped", line: "in the earlier run" });
    expect(look([row])).toBeUndefined();
  });
});

describe("where the work is", () => {
  it("goes with the run, also to a question", async () => {
    expect((await at("issue", 37_500)).work).toEqual({ step: `${FIX}.body[1]`, row: "prime.triage.fix.iter_1.review" });
    expect((await at("issue", 200)).work).toEqual({ step: "effects[1]", row: "prime.triage" });
    expect((await at("issue", 20_000)).work).toEqual({ step: `${FIX}.while`, row: "prime.triage.fix" });
  });

  it("is at the end where it failed or was stopped, or what ended last", async () => {
    expect((await at("failed")).work?.row).toBe("prime.check.coverage");
    expect((await at("stopped")).work?.row).toBe("prime.long_work");
    expect((await at("issue")).work?.step).toBe(`${PLAN}.effects[0]`);
  });
});
