import { expect, it } from "vitest";
import { inlineOf, markdown, type Block, type Inline } from "./read-markdown";

/** The blocks in short, to compare them by eye. */
const inline = (inlines: Inline[]): string =>
  inlines
    .map((one) => {
      switch (one.kind) {
        case "text":
          return one.text;
        case "break":
          return "<br>";
        case "code":
          return `<code>${one.text}</code>`;
        case "link":
          return `<a ${one.url}>${inline(one.inside)}</a>`;
        default:
          return `<${one.kind}>${inline(one.inside)}</${one.kind}>`;
      }
    })
    .join("");
const short = (block: Block): unknown => {
  switch (block.kind) {
    case "paragraph":
      return inline(block.inside);
    case "heading":
      return [`h${block.level}`, inline(block.inside)];
    case "code":
      return ["code", block.language, block.text];
    case "quote":
      return ["quote", ...block.blocks.map(short)];
    case "list":
      return [
        block.start ?? "-",
        ...block.items.map(({ blocks, done }) => [...(done === null ? [] : [done]), ...blocks.map(short)]),
      ];
    case "table":
      return ["table", block.head.map(inline), ...block.rows.map((row) => row.map(inline))];
    case "rule":
      return "rule";
  }
};
const read = (text: string) => markdown(text).map(short);

it("reads the blocks that models write", () => {
  expect(read("# Title #\nOne\ntwo\n\n---\n> a\nb\n\n```py\nx = 1\n\n```\nEnd")).toEqual([
    ["h1", "Title"],
    "One\ntwo",
    "rule",
    ["quote", "a\nb"],
    ["code", "py", "x = 1\n"],
    "End",
  ]);
  expect(read("- a\n  - b\n- [x] c\n\n  more\n\n3. x\n4. y")).toEqual([
    ["-", ["a", ["-", ["b"]]], [true, "c", "more"]],
    [3, ["x"], ["y"]],
  ]);
  expect(read("| a | b |\n|---|:-:|\n| 1 | `2` |\n| 3 |")).toEqual([["table", ["a", "b"], ["1", "<code>2</code>"], ["3", ""]]]);
});

it("reads the marks in a line", () => {
  expect(inline(inlineOf("**a `b*` c** *d* __e__ ~~f~~ g_h_i 2 * 3 * 4"))).toBe(
    "<strong>a <code>b*</code> c</strong> <em>d</em> <strong>e</strong> <del>f</del> g_h_i 2 * 3 * 4",
  );
  expect(inline(inlineOf("\\*a\\* and **not closed"))).toBe("*a* and **not closed");
});

it("has no HTML and no link but to the web", () => {
  expect(read("<img src=x onerror=alert(1)>")).toEqual(["<img src=x onerror=alert(1)>"]);
  expect(inline(inlineOf("[a](javascript:alert(1)) [b](file:///etc/passwd)"))).toBe(
    "[a](javascript:alert(1)) [b](file:///etc/passwd)",
  );
  expect(inline(inlineOf('[a](https://a.example/x_(y) "t"), ![p](https://b.example/p.png) and https://c.example/d.'))).toBe(
    "<a https://a.example/x_(y)>a</a>, <a https://b.example/p.png>p</a> and <a https://c.example/d>https://c.example/d</a>.",
  );
});

it("reads a reply that is still written", () => {
  expect(read("Look:\n```python\ndef f(")).toEqual(["Look:", ["code", "python", "def f("]]);
});

/**
 * The milliseconds that this thread computes for *text*: the clock counts what other programs do, too. A measurement is
 * as many runs as take ten milliseconds together.
 */
function computing(text: string): number {
  const before = process.threadCpuUsage();
  for (let runs = 1; ; runs++) {
    markdown(text);
    const { user, system } = process.threadCpuUsage(before);
    if (user + system >= 10_000) return (user + system) / 1000 / runs;
  }
}

/** Four times the text takes about four times as long, and sixteen times if each piece looks through all the others. */
it("stays quick with a text that is made to be slow", { timeout: 120_000 }, () => {
  for (const piece of ["*a ", "_a ", "[", "`a", "**", "> ", "- ", "[a](", "| a ", "*a_ ", "~~ a"]) {
    for (const [text, times] of [
      [piece, 5_000],
      [`${piece}\n`, 1_000],
    ] as const) {
      const [small, large] = [text.repeat(times), text.repeat(times * 4)];
      let [fewer, more] = [Infinity, Infinity];
      const start = process.threadCpuUsage();
      const long = () => process.threadCpuUsage(start).user > 5_000_000;
      // The fastest of five turns, and of up to twenty while it is over, but of three once they have taken five seconds.
      for (let turn = 1; turn <= 5 || (turn <= 20 && more / fewer > 10); turn++) {
        if (turn > 3 && long()) break;
        fewer = Math.min(fewer, computing(small));
        more = Math.min(more, computing(large));
      }
      expect(more / fewer, `${JSON.stringify(text)}: ${fewer} and ${more} ms`).toBeLessThan(10);
    }
  }
});
