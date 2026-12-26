import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * Every color in the page is a role of the theme or a mix of two of them, so that a theme changes
 * everything. These are the ways to write any other color.
 */
const NAMED = "white|black|gray|grey|red|green|blue|yellow|orange|purple|pink|brown|cyan|teal|navy|silver|gold|magenta";
const OTHER_COLORS = [
  /#(?:[\da-f]{8}|[\da-f]{6}|[\da-f]{3,4})\b/i,
  /\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(/i,
  // A named color as the value of a property, or of an attribute.
  new RegExp(
    `(?:color|background|border[\\w-]*|outline|fill|stroke|shadow)["']?\\s*[:=][^;\\n]*(?<![\\w-])(?:${NAMED})(?![\\w-])`,
    "i",
  ),
  // Tailwind's own palette: bg-red-500, text-white.
  new RegExp(`\\b(?:bg|text|border|fill|stroke|ring|outline)-(?:${NAMED}|slate|zinc|neutral|stone)(?:-\\d+)?\\b`),
];

const otherColor = (line: string) => OTHER_COLORS.map((pattern) => line.match(pattern)?.[0]).find(Boolean);

const root = join(import.meta.dirname, "../..");
const files = Object.fromEntries(
  ["index.html", ...readdirSync(join(root, "src"), { recursive: true, encoding: "utf8" }).map((file) => join("src", file))]
    .filter((file) => /\.(html|css|tsx?)$/.test(file) && !/\.test\.tsx?$/.test(file))
    .map((file) => [file.replaceAll("\\", "/"), readFileSync(join(root, file), "utf8")]),
);

describe("the page's code", () => {
  it("is read", () => {
    expect(Object.keys(files)).toEqual(expect.arrayContaining(["src/styles.css", "src/kit/kit.css", "src/App.tsx"]));
    expect(files["src/styles.css"]).toContain("var(--c-text)");
  });

  it("names no color of its own", () => {
    const found = Object.entries(files).flatMap(([file, text]) =>
      text.split("\n").flatMap((line, index) => {
        const color = otherColor(line);
        return color ? [`${file}:${index + 1}: ${color}`] : [];
      }),
    );
    // Text on a fill is black or white when neither of the theme's two colors can be read there.
    expect(found.map((place) => place.replace(/:\d+:/, ":"))).toEqual([
      "src/themes/theme-vars.ts: #000000",
      "src/themes/theme-vars.ts: #ffffff",
    ]);
  });

  it.each([
    "color: #fff;",
    "background: rgb(0 0 0 / 50%);",
    "fill: white;",
    'stroke="red"',
    'class="bg-red-500"',
    "border: 1px solid gray",
  ])("would be caught with %s", (line) => expect(otherColor(line)).toBeTruthy());

  it("may mix two roles", () => {
    expect(otherColor("background: color-mix(in oklab, var(--c-text) 22%, var(--c-background));")).toBeUndefined();
  });
});
