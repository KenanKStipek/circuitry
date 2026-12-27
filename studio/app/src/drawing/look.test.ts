import { describe, expect, it } from "vitest";
import type { Step } from "../core/core";
import { anOutline, aStep } from "../test/random-outline";
import { tableMeasure } from "../test/table-measure";
import { layout } from "./layout";
import { wasGone } from "./look";
import type { Overlay, StepStatus } from "./overlay";

describe("the ways that a run has gone", () => {
  /** An `if` with these branches and a step after it, and the wires from the `if` that were gone. */
  function gone(branches: Step[], reached: string[]) {
    const asked = aStep("if", "effects[0]", { steps: branches });
    const drawn = layout(anOutline([asked, aStep("prompt", "effects[1]")]), undefined, 900, { measure: tableMeasure });
    const done = ["effects[0]", "effects[1]", ...reached].map((id) => [id, { status: "done" as const }]);
    const overlay: Overlay = { steps: Object.fromEntries(done), passes: {}, written: {} };
    const box = (id: string) => drawn.boxes.find((box) => box.id === id);
    const ways = drawn.wires.filter((wire) => wire.from === asked.document_path);
    expect(ways.map(({ kind }) => kind).sort()).toEqual(["no", "yes"]);
    return ways.filter((wire) => wasGone(wire, drawn, box, overlay)).map(({ kind }) => kind);
  }
  const onYes = aStep("prompt", "effects[0].then[0]", { branch: "then" });
  const onNo = aStep("prompt", "effects[0].else[0]", { branch: "else" });

  it.each([
    ["then", [onYes], [onYes.document_path], ["yes"]],
    ["past then", [onYes], [], ["no"]],
    ["else", [onNo], [onNo.document_path], ["no"]],
    ["past else", [onNo], [], ["yes"]],
    ["then, not else", [onYes, onNo], [onYes.document_path], ["yes"]],
    ["else, not then", [onYes, onNo], [onNo.document_path], ["no"]],
  ])("%s", (_, branches, reached, ways) => expect(gone(branches, reached)).toEqual(ways));

  describe("back to a loop's question", () => {
    const [yes, no] = [onYes, onNo].map((one) => ({
      ...one,
      document_path: one.document_path.replace("effects[0]", "effects[0].body[0]"),
    })) as [Step, Step];
    /** The steps from which the ways back were gone, in a loop with an `if` at its end. */
    function back(now: number, of: number | null, onYes: StepStatus, min_iterations: number | null = null) {
      const asked = aStep("if", "effects[0].body[0]", { branch: "body", steps: [yes, no] });
      const condition = { field: "while", mode: "cel", text: null, span: asked.span };
      const loop = aStep("loop", "effects[0]", { condition, steps: [asked], min_iterations });
      const drawn = layout(anOutline([loop]), undefined, 900, { measure: tableMeasure });
      const box = (id: string) => drawn.boxes.find((box) => box.id === id);
      const steps: Overlay["steps"] = {
        [yes.document_path]: { status: onYes },
        [no.document_path]: { status: "not-taken" },
        "effects[0].while": { status: "done" },
      };
      const overlay: Overlay = { steps, passes: { "effects[0]": { now, of, word: "pass" } }, written: {} };
      return drawn.wires.filter((wire) => wire.kind === "again" && wasGone(wire, drawn, box, overlay)).map(({ from }) => from);
    }

    it("lead from the branch that was taken", () => expect(back(2, null, "done")).toEqual([yes.document_path]));

    it("are gone once the first pass is over, for it asks again then", () => {
      expect(back(1, null, "running")).toEqual([]);
      expect(back(1, null, "done")).toEqual([yes.document_path]);
      expect(back(1, 3, "handled")).toEqual([yes.document_path]);
    });

    it("aren't gone after the only pass that it can make", () => {
      expect(back(1, 1, "done")).toEqual([]);
      expect(back(2, 2, "done")).toEqual([yes.document_path]);
    });

    it("lead to the first step instead if it asks last, and are gone from the second pass on", () => {
      expect(back(1, null, "done", 1)).toEqual([]);
      expect(back(2, null, "done", 1)).toEqual(["effects[0].while"]);
    });
  });
});
