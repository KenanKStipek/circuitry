import { expect, it } from "vitest";
import { shortName } from "./short-name";

it("says a model without whose it is", () => {
  expect(shortName("anthropic/claude-opus-5-6")).toBe("claude-opus-5-6");
  expect(shortName("openrouter/meta/llama-4:free")).toBe("llama-4:free");
  for (const name of ["qwen2.5:7b", "2 models", "claude_code", "odd/", ""]) expect(shortName(name)).toBe(name);
});
