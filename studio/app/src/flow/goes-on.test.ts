import { describe, expect, it } from "vitest";
import type { Bar } from "../runs/on-document";
import type { RunView } from "../core/core";
import { applyRunChange } from "../core/run-changes";
import { recordedTries } from "../core/stand-in-tries";
import { overlayOf } from "../runs/on-document";
import { linesOf, passOf, placeWithLoop, sinceThen, spanOfBoth, withPlansAsOne } from "./goes-on";
import { outlineRows } from "./outline-rows";

/** The run that goes on after `review`, as it was so many milliseconds after its start. */
async function wentOn(now = Infinity) {
  const { go_on: run, earlier_line: earlier } = await recordedTries();
  const view = run.changes.reduce<RunView>((view, [at, change]) => (at <= now ? applyRunChange(view, change) : view), run.first);
  return { view, outline: run.outline, earlier, from: view.run.from! };
}
const said = (view: RunView) =>
  sinceThen(view).map((line) => (line.kind === "decision" ? `◆ ${line.question} → ${line.answer}` : line.text));

describe("what is said of a run that goes on", () => {
  it("names the pass, and the step where there is none", async () => {
    const { from } = await wentOn();
    expect(passOf(from)).toBe("Pass 2");
    expect(passOf({ ...from, place: "review" })).toBe("review");
    const names = ["triage", "fix", "pass 2", "review"];
    expect(placeWithLoop(from, names)).toBe("fix › pass 2 › review");
    expect(placeWithLoop({ ...from, place: "goal" }, ["goal"])).toBe("goal");
  });

  it("tells what followed as it comes, and nothing that was reused", async () => {
    expect(said((await wentOn(4_000)).view)).toEqual([]);
    expect(said((await wentOn(4_200)).view)[0]).toBe("◆ Does this review ask for a change? → no");
    const { view } = await wentOn(17_100);
    expect(said(view)).toEqual(["◆ Does this review ask for a change? → no", "follow_up · plan 1 of 3", "3 new steps, checked"]);
  });

  it("has a line for a loop, and none for the ones in it", async () => {
    const { view } = await wentOn();
    const inner = { id: "prime.triage.follow_up.inner.again", step: null, now: 1, of: null, word: "pass" as const };
    const row = { ...view.steps.at(-1)!, id: `${inner.id}.iter_0.a`, started: 5, is_reused: false };
    const more = { ...view, passes: [...view.passes, inner], steps: [...view.steps, row] };
    expect(said(more)).toEqual(said(view));
  });

  it("says in the outline whose value a step has", async () => {
    const { view, outline } = await wentOn();
    const rows = outlineRows(outline, view, overlayOf(outline, view, 0));
    expect(rows.filter(({ words }) => words === "edited").map(({ name }) => name)).toEqual(["review"]);
  });
});

describe("the timeline of both runs", () => {
  const bar = (row: string, start: number, end: number | null): Bar => ({
    id: `${row}@${start}`,
    row,
    name: row.split(".").at(-1)!,
    kind: "call",
    start,
    end,
    status: "done",
  });

  it("has the steps of a plan as one bar", async () => {
    const { earlier } = await wentOn();
    const names = withPlansAsOne(earlier.timeline).map(({ name }) => name);
    expect(names.slice(-3)).toEqual(["propose_steps", "3 steps", "propose_steps"]);
    const [together] = withPlansAsOne([
      bar("a.generated.iter_0.x", 0, 5),
      { ...bar("a.generated.iter_0.y", 2, 4), status: "failed" },
      bar("a.generated.iter_1.x", 6, 7),
    ]);
    expect([together!.start, together!.end, together!.status, together!.name]).toEqual([0, 5, "failed", "2 steps"]);
  });

  it("has what runs side by side on lines of its own", () => {
    const lines = linesOf([bar("a", 0, 10), bar("b", 5, null), bar("c", 10, 12), bar("d", 11, 13)]);
    expect(lines.map((line) => line.map(({ name }) => name))).toEqual([["a", "c"], ["b"], ["d"]]);
  });

  it("stays as it is until the new run is longer than the earlier one", async () => {
    const { earlier } = await wentOn();
    const end = earlier.timeline.at(-1)!.end!;
    expect(spanOfBoth(earlier, 1_000, true)).toBe(end * 1.02);
    expect(spanOfBoth(earlier, end - earlier.parts_at - 1, true)).toBe(end * 1.02);
    const later = spanOfBoth(earlier, end, true);
    expect(later).toBeGreaterThan(earlier.parts_at + end);
    expect(spanOfBoth(earlier, end + 10, true)).toBe(later);
  });
});
