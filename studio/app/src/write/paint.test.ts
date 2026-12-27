import { yamlLanguage } from "@codemirror/lang-yaml";
import { Text } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import { paintYaml } from "./paint";

/** Each painted piece of a text: `key type`. */
function painted(text: string) {
  const pieces = paintYaml(yamlLanguage.parser.parse(text), Text.of(text.split("\n")), 0, text.length);
  return pieces.filter(({ paint }) => paint !== "sign").map(({ from, to, paint }) => `${paint} ${text.slice(from, to)}`);
}

describe("the colors of a document", () => {
  it("tell keys, words, numbers, notes and what steers apart", () => {
    expect(painted("- type: loop # again\n  max: 5\n  name: loop\n  done: true\n")).toEqual([
      "key type",
      "steer loop",
      "comment # again",
      "key max",
      "number 5",
      "key name",
      "key done",
      "number true",
    ]);
  });

  it("show the templates in a text, quoted or in a block", () => {
    expect(painted('a: "Hi {{input.you}}"\n')).toEqual(["key a", 'string "Hi {{input.you}}"', "template {{input.you}}"]);
    const block = painted("a: |\n  Hi\n  {{{prime.x.value}}}\n");
    expect(block.at(-1)).toBe("template {{{prime.x.value}}}");
    expect(block[1]).toMatch(/^string [\s\S]*Hi/);
  });

  it("show the parts of an expression, and not its own quotes as a text", () => {
    expect(painted("expr: \"size(prime.x.value) > 2 && a == 'b'\"\n").slice(1)).toEqual([
      "name \"size(prime.x.value) > 2 && a == 'b'\"",
      "steer size",
      "number 2",
      "string 'b'",
    ]);
  });
});
