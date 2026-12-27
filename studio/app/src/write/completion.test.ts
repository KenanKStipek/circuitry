import { Text } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import type { Vocabulary } from "../core/core";
import recorded from "../core/recorded-vocabulary.json";
import { aroundOf } from "./completion";

const vocabulary = recorded.vocabulary as Vocabulary;

/** What fits at the `|` in a text. */
function at(text: string) {
  const place = text.indexOf("¦");
  return aroundOf(Text.of(text.replace("¦", "").split("\n")), place, vocabulary);
}

describe("the keys that fit at a place", () => {
  it("are those of the document at its edge", () => {
    expect(at("name: x\n¦\neffects:\n  - type: prompt\n")).toMatchObject({ keys: "document", has: ["name", "effects"] });
  });

  it("are those of the step's type, wherever it says it", () => {
    expect(at("effects:\n  - type: loop\n    ¦\n    name: x\n")).toMatchObject({ keys: "loop", has: ["type", "name"] });
    expect(at("effects:\n  - ¦\n    type: tool\n")).toMatchObject({ keys: "tool", has: ["type"] });
    expect(at("effects:\n  - ¦\n  - type: tool\n")).toMatchObject({ keys: "step", has: [] });
  });

  it("are those of what the lines are in", () => {
    const loop = "effects:\n  - type: loop\n    while:\n      mode: cel\n      ¦\n    body:\n      - type: prompt\n        mo\n";
    expect(at(loop)).toMatchObject({ keys: "loop.while", has: ["mode"] });
    expect(at(loop.replace("¦", "").replace("mo\n", "mo¦\n"))).toMatchObject({ keys: "prompt", has: ["type"] });
    expect(at("effects:\n  - type: loop\n    while:\n      mode: ¦\n")).toMatchObject({ keys: "loop.while", key: "mode" });
  });

  it("aren't guessed under a key that takes anything", () => {
    expect(at("effects:\n  - type: prompt\n    inputs:\n      ¦\n")).toBeNull();
  });
});
