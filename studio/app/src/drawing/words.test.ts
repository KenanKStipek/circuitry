import { describe, expect, it } from "vitest";
import type { Condition } from "../core/core";
import { aStep, written } from "../test/random-outline";
import { tableMeasure } from "../test/table-measure";
import { cut } from "./measure";
import { frameNote, noteOf, questionOf, wholeQuestion } from "./words";

const asks = (text: string, mode = "model"): Condition => ({ field: "if", mode, text: written(text), span: written("").span });

describe("a question", () => {
  it.each([
    ["Is this a bug? {{input.issue}}", "Is this a bug?"],
    ["{{prime.review.value}}\nDoes this review ask for a change?\n", "Does this review ask for a change?"],
    ["Does it delete data? Request: {{input.request}}", "Does it delete data?"],
    ["You are careful. Is {{input.a}} right?\nIs it safe?", "Is it safe?"],
    ["Answer yes if it's safe.", "Answer yes if it's safe."],
    ["{{input.question}}", "{{input.question}}"],
    // Never only a piece of a sentence, which can say the opposite.
    [
      "Should it ask a question instead of writing a\ndraft this turn?\n\nAnswer yes or no.",
      "Should it ask a question instead of writing a draft this turn?",
    ],
    ["Is the score above 0.5?", "Is the score above 0.5?"],
    ["Does README.md mention it?", "Does README.md mention it?"],
    ["Is {{input.a}} right?", "Is … right?"],
    ["Read this.\nIs {{{input.a}}} not\n{{input.b}}\nor the like?", "Is … not … or the like?"],
    ["{{input.a}}\nis right?", "… is right?"],
    ["Is it a fruit, e.g. an apple, or no. 1 of Mr. Smith?", "Is it a fruit, e.g. an apple, or no. 1 of Mr. Smith?"],
    ["Read it. Should we not involve Acme Inc. Legal first?", "Should we not involve Acme Inc. Legal first?"],
    ["Read it. Did J. Smith of the U.S. Senate refuse?", "Did J. Smith of the U.S. Senate refuse?"],
    ["Are there no pears, plums, etc. In the basket?", "Are there no pears, plums, etc. In the basket?"],
    ["This is the plan. Is it done?", "Is it done?"],
    ["Goal: {{input.goal}}\n{{#input.all}}{{.}} {{/input.all}}\nIs it reached?", "Is it reached?"],
  ])("of %j is %j", (text, question) => expect(questionOf(asks(text))).toBe(question));

  it.each([
    ["state.input.a == true\n  && state.input.b", "input.a == true && input.b"],
    ["!has(state.prime.look.value) || state.prime.look.value != 'done'", "!has(look.value) || look.value != 'done'"],
    ["size(state.input.all) > 2 && item.state.open", "size(input.all) > 2 && item.state.open"],
    [
      `state.prime.a.value == 'in state.prime.a' || my_state.b == "state.b"`,
      `a.value == 'in state.prime.a' || my_state.b == "state.b"`,
    ],
  ])("in CEL is the expression without what all of them begin with: %j", (text, question) => {
    expect(questionOf(asks(text, "cel"))).toBe(question);
  });

  it("is there as a whole too, in one line", () => {
    expect(wholeQuestion(asks("{{input.a}}\n\nIs it right?\nAnswer yes or no.\n"))).toBe(
      "{{input.a}} Is it right? Answer yes or no.",
    );
    expect(wholeQuestion(null)).toBe("no condition");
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
