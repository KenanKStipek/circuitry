import { describe, expect, it } from "vitest";
import type { Step } from "../core/core";
import { anOutline, aStep } from "../test/random-outline";
import { tableMeasure } from "../test/table-measure";
import { layout } from "./layout";
import { wasGone } from "./look";
import type { Overlay } from "./overlay";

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

  it("back to a loop's question lead from the branch that was taken", () => {
    const inside = [onYes, onNo].map((one) => ({
      ...one,
      document_path: one.document_path.replace("effects[0]", "effects[0].body[0]"),
    }));
    const asked = aStep("if", "effects[0].body[0]", { branch: "body", steps: inside });
    const condition = { field: "while", mode: "cel", text: null, span: asked.span };
    const loop = aStep("loop", "effects[0]", { condition, steps: [asked] });
    const drawn = layout(anOutline([loop]), undefined, 900, { measure: tableMeasure });
    const box = (id: string) => drawn.boxes.find((box) => box.id === id);
    const back = (now: number) => {
      const steps: Overlay["steps"] = {
        [inside[0]!.document_path]: { status: "done" },
        [inside[1]!.document_path]: { status: "not-taken" },
      };
      const overlay: Overlay = { steps, passes: { "effects[0]": { now, of: null, word: "pass" } }, written: {} };
      return drawn.wires.filter((wire) => wire.kind === "again" && wasGone(wire, drawn, box, overlay)).map(({ from }) => from);
    };
    expect(back(1)).toEqual([]);
    expect(back(2)).toEqual([inside[0]!.document_path]);
  });
});
