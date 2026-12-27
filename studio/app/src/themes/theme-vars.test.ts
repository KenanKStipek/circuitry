import { describe, expect, it } from "vitest";
import type { Theme } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { contrast, FILLS, textOn, themeVars } from "./theme-vars";

const themes = recordedThemes as Theme[];

describe("the text on filled things", () => {
  it("measures contrast as WCAG does", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21);
    expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 2);
  });

  it.each(themes.flatMap((theme) => FILLS.map((fill) => [theme.title, fill, theme] as const)))(
    "%s: is readable on %s",
    (_title, fill, theme) => {
      const color = theme.colors[fill];
      const text = textOn(color, theme.colors);
      expect(contrast(text, color)).toBeGreaterThanOrEqual(4.5);
      const own = [theme.colors.background, theme.colors.text];
      const readable = own.filter((candidate) => contrast(candidate, color) >= 4.5);
      if (readable.length) expect(own).toContain(text);
    },
  );
});

describe("a theme as CSS variables", () => {
  it("has every role under osi's name, and a text color for every fill", () => {
    const theme = themes.find(({ name }) => name === "catppuccin-mocha")!;
    const vars = themeVars(theme);
    expect(vars["--c-border-focused"]).toBe(theme.colors.border_focused);
    expect(vars["--c-on-accent-primary"]).toBe(theme.colors.background);
    expect(Object.keys(vars)).toHaveLength(Object.keys(theme.colors).length + FILLS.length);
  });
});
