import { describe, expect, it } from "vitest";
import type { Changes } from "./core";
import { applyChanges, applyRunChange } from "./run-changes";
import { recordedRuns } from "./stand-in-runs";

const { runs } = await recordedRuns();

describe("the changes of a run", () => {
  it.each(Object.keys(runs))("lead from its first view to its last: %s", (name) => {
    const { first, changes, last } = runs[name]!;
    expect(changes.reduce((view, [, change]) => applyRunChange(view, change), first)).toEqual(last);
  });

  it("leave alone what they aren't about", () => {
    const { first, changes } = runs["issue"]!;
    const before = changes.slice(0, 8).reduce((view, [, change]) => applyRunChange(view, change), first);
    const [, change] = changes[8]!;
    const after = applyRunChange(before, change);
    const touched = new Set(change.steps?.put.map(({ item }) => item.id));
    const same = after.steps.filter((step) => !touched.has(step.id));
    expect(same.length).toBeGreaterThan(0);
    for (const step of same) expect(before.steps).toContain(step);
  });
});

it("a change takes out, replaces and puts in", () => {
  const list = ["a", "b", "c"].map((id) => ({ id, nth: 1 }));
  const changes: Changes<{ id: string; nth: number }> = {
    gone: ["a"],
    put: [
      { after: null, item: { id: "d", nth: 2 } },
      { after: "d", item: { id: "b", nth: 2 } },
      { after: "b", item: { id: "e", nth: 2 } },
    ],
  };
  expect(applyChanges(list, changes).map(({ id, nth }) => id + nth)).toEqual(["d2", "b2", "e2", "c1"]);
  expect(applyChanges(list, null)).toBe(list);
});
