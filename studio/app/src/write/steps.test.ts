import { describe, expect, it } from "vitest";
import type { Outline, Step } from "../core/core";
import { recorded } from "../test/recorded";
import { allSteps, readersOf, readersOfInput, readsOf, statePathsFor, withoutPlaces, withUsedSteps } from "./steps";

const { outline } = recorded("issue").inspection;
const PATCH = "effects[1].then[0].body[0]";
const REVIEW = "effects[1].then[0].body[1]";
const stepIn = (outline: Outline, id: string) => allSteps(outline.steps).find(({ step }) => step.document_path === id)!.step;

describe("who reads a step", () => {
  it("is each reader once, with what asks and which pass", () => {
    expect(readersOf(outline, REVIEW)).toEqual([
      { id: "effects[1].then[0]", box: "effects[1].then[0].while", words: "fix › while" },
      { id: PATCH, box: PATCH, words: "patch, next pass" },
    ]);
    expect(readersOf(outline, "effects[0]")).toEqual([]);
    expect(readersOfInput(outline, "issue").map(({ words }) => words)).toContain("goal");
    expect(readersOfInput(outline, "iss")).toEqual([]);
  });

  it("reads each path once", () => {
    const step = stepIn(outline, PATCH);
    const twice = { ...step, reads: [...step.reads, ...step.reads] };
    expect(readsOf(twice).map(({ path }) => path)).toEqual([
      "input.issue",
      "prime.fix.prev.patch.value",
      "prime.fix.prev.review.value",
    ]);
  });
});

describe("the paths that a step can read", () => {
  const paths = (here: string | null) => statePathsFor(outline, here).map(({ path }) => path);

  it("are the names of those before it, and of the pass before in a loop", () => {
    expect(paths(REVIEW)).toEqual([
      "prime.goal.value",
      "prime.patch.value",
      "prime.fix.prev.patch.value",
      "prime.fix.prev.review.value",
    ]);
  });

  it("aren't those of steps that come later", () => {
    expect(paths(PATCH)).toEqual(["prime.goal.value", "prime.fix.prev.patch.value", "prime.fix.prev.review.value"]);
    expect(paths("effects[0]")).toEqual([]);
  });

  it("are the body's for the question of its loop", () => {
    expect(paths("effects[1].then[0]")).toContain("prime.review.value");
  });

  it("lead into a loop that has ended by its last pass", () => {
    const loops = recorded("issue").inspection.outline;
    const after: Step = {
      ...stepIn(loops, "effects[0]"),
      document_path: "effects[2]",
      name: { ...loops.steps[0]!.name!, text: "end" },
    };
    const found = statePathsFor({ ...loops, steps: [...loops.steps, after] }, "effects[2]").map(({ path }) => path);
    expect(found).toContain("prime.triage.value");
    expect(found.filter((path) => path.includes("review"))).toEqual(["prime.triage.fix.last.review.value"]);
  });
});

describe("the steps of a document that is used", () => {
  const step = (id: string, more: Partial<Step> = {}): Step => ({
    ...stepIn(outline, "effects[0]"),
    document_path: id,
    reads: [],
    ...more,
  });
  const span = outline.steps[0]!.span;
  const uses = { by: "path" as const, document: { text: "child.yml", span } };
  const inside = [
    step("effects[0].effects[0]", { file: "child.yml" }),
    step("effects[0].effects[1]", {
      file: "child.yml",
      reads: [{ path: "prime.goal.value", step: "effects[0].effects[0]", document_path: "effects[0].effects[1].template", span }],
    }),
  ];
  const checked: Outline = { ...outline, steps: [step("effects[0]", { kind: "use", uses, flow: "tree", steps: inside })] };

  it("stay between two checks, also when the step has moved", () => {
    const now: Outline = { ...outline, steps: [step("effects[0]"), step("effects[1]", { kind: "use", uses })] };
    const [, used] = withUsedSteps(now, checked).steps;
    expect(used!.flow).toBe("tree");
    expect(used!.steps.map(({ document_path }) => document_path)).toEqual(["effects[1].effects[0]", "effects[1].effects[1]"]);
    expect(used!.steps[1]!.reads[0]).toMatchObject({
      step: "effects[1].effects[0]",
      document_path: "effects[1].effects[1].template",
    });
  });

  it("go when it uses another one", () => {
    const other = { ...uses, document: { text: "other.yml", span } };
    const now: Outline = { ...outline, steps: [step("effects[0]", { kind: "use", uses: other })] };
    expect(withUsedSteps(now, checked).steps[0]!.steps).toEqual([]);
    expect(withUsedSteps(now, undefined)).toBe(now);
  });
});

describe("an outline without its places", () => {
  it("is the same while words are typed, and another one with another name", () => {
    const moved = JSON.parse(JSON.stringify(outline), (key, value) => (key === "line" ? value + 3 : value)) as Outline;
    expect(withoutPlaces(moved)).toBe(withoutPlaces(outline));
    expect(withoutPlaces(recorded("a renamed step").inspection.outline)).not.toBe(withoutPlaces(outline));
  });
});
