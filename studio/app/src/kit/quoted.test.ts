import { expect, it } from "vitest";
import { shortened, visible } from "./quoted";
import { wordsOf } from "./words-of";

const sign = (code: number) => String.fromCodePoint(code);

it("names what nobody would see, and leaves every other text alone", () => {
  for (const code of [0x0a, 0x1b, 0x61c, 0x200b, 0x200f, 0x202e, 0x2066, 0xfeff, 0xe0041])
    expect(visible(`a${sign(code)}b`)).toBe(`a\\u{${code.toString(16)}}b`);
  const joined = [`می${sign(0x200c)}خواهم`, `${sign(0x1f469)}${sign(0x200d)}${sign(0x1f4bb)}`];
  for (const text of ["utilities/summarize", "übung", "كتاب", "日本語 …", ...joined]) expect(visible(text)).toBe(text);
});

it("shortens in the middle, and never through a sign", () => {
  expect(shortened("abcdefghij", 10)).toBe("abcdefghij");
  expect(shortened("abcdefghijk", 7)).toBe("abc…ijk");
  const both = `${sign(0x1f469)}${sign(0x200d)}${sign(0x1f4bb)}`;
  expect(shortened(both.repeat(6), 5)).toBe(`${both}${both}…${both}${both}`);
});

it("shows an error with its lines, and what is hidden in it", () => {
  expect(wordsOf(new Error(`one\ntwo${sign(0x202e)}`))).toBe("one\ntwo\\u{202e}");
});
