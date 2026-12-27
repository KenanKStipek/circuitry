import { Text } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import { changeBetween, placeOf } from "./places";

describe("a place that the core names", () => {
  const text = Text.of(["a: 😀 b", "c"]);
  const at = (line: number, column: number) => placeOf(text, { line, column, offset: 0 });

  it("counts characters, and the editor counts 😀 as two", () => {
    expect([at(0, 3), at(0, 4), at(0, 5)]).toEqual([3, 5, 6]);
    expect(text.sliceString(at(0, 5), at(0, 6))).toBe("b");
  });

  it("is at the end of the line or of the text when it isn't there", () => {
    expect([at(0, 99), at(1, 0), at(1, 9), at(7, 3)]).toEqual([7, 8, 9, 9]);
  });
});

describe("the change between two texts", () => {
  it("is the one stretch that is different", () => {
    for (const [before, after] of [
      ["one two three", "one 2 three"],
      ["aaa", "aaaa"],
      ["aaaa", "aa"],
      ["", "x"],
      ["same", "same"],
    ] as const) {
      const { from, to, insert } = changeBetween(before, after);
      expect(before.slice(0, from) + insert + before.slice(to)).toBe(after);
    }
    expect(changeBetween("one two three", "one 2 three")).toEqual({ from: 4, to: 7, insert: "2" });
  });
});
