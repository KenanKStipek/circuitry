import { describe, expect, it } from "vitest";
import type { Condition } from "../core/core";
import { aStep, written } from "../test/random-outline";
import { tableMeasure } from "../test/table-measure";
import { cut } from "./measure";
import { frameNote, noteOf, questionOf } from "./words";

const asks = (text: string, mode = "model"): Condition => ({ field: "if", mode, text: written(text), span: written("").span });

describe("a question", () => {
  it.each([
    ["Is this a bug? {{input.issue}}", "Is this a bug?"],
    ["{{prime.review.value}}\nDoes this review ask for a change?\n", "Does this review ask for a change?"],
    ["Does it delete data? Request: {{input.request}}", "Does it delete data?"],
    ["You are careful. Is {{input.a}} right?\nIs it safe?", "Is it safe?"],
    ["Answer yes if it's safe.", "Answer yes if it's safe."],
    ["{{input.question}}", "{{input.question}}"],
  ])("of %j is %j", (text, question) => expect(questionOf(asks(text))).toBe(question));

  it("in CEL is the whole expression, in one line", () => {
    expect(questionOf(asks("state.input.a == true\n  && state.input.b", "cel"))).toBe("state.input.a == true && state.input.b");
  });

  it("that isn't written yet says so", () => {
    expect(questionOf(null)).toBe("no condition");
    expect(questionOf(asks(""))).toBe("no condition");
  });
});

describe("what a step says about itself", () => {
  const limit = (name: string, value: number) => ({ name, value, span: written("").span });
  const each = { in: "input.all", as: "one" };

  it.each([
    [aStep("loop", "", { limits: [limit("max_iterations", 5)] }), "up to 5 passes"],
    [aStep("loop", "", { limits: [limit("max_iterations", 1)] }), "up to 1 pass"],
    [aStep("loop", ""), ""],
    [aStep("loop", "", { each }), "each one in input.all"],
    [aStep("loop", "", { each: { in: null, as: "item" }, flow: "tree" }), "each item in a list, side by side"],
    [aStep("loop", "", { each, limits: [limit("max_iterations", 9)] }), "each one in input.all, up to 9 passes"],
    [aStep("reflector", ""), "one plan"],
    [aStep("reflector", "", { limits: [limit("max_effects", 5)] }), "one plan of up to 5 steps"],
    [aStep("reflector", "", { limits: [limit("max_iterations", 3), limit("max_steps", 4)] }), "up to 3 plans, 4 steps each"],
  ])("in its border", (step, note) => expect(frameNote(step)).toBe(note));

  it("in its box", () => {
    expect(noteOf(aStep("tool", "", { provider: "fs" }))).toBe("tool · fs");
    expect(noteOf(aStep("prompt", "", { name: written("ask") }))).toBe("prompt");
    // Its kind is its title then.
    expect(noteOf(aStep("prompt", ""))).toBe("");
    expect(noteOf(aStep("", ""))).toBe("no type");
  });
});

describe("a text that is too long", () => {
  it("ends in … as late as possible", () => {
    const short = cut("a_name_that_is_too_long", 90, "title", tableMeasure);
    expect(short).toMatch(/^a_name.*…$/);
    expect(tableMeasure(short, "title")).toBeLessThanOrEqual(90);
    expect(tableMeasure(short, "title")).toBeGreaterThan(74);
  });

  it("isn't cut through a sign of two parts", () => expect(cut("🎄🎄🎄🎄🎄🎄", 60, "title", tableMeasure)).toMatch(/^🎄+…$/u));

  it("is left alone when it fits", () => expect(cut("short", 90, "title", tableMeasure)).toBe("short"));
});
