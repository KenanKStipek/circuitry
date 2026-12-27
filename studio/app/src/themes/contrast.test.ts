import { formatColor } from "@ui-sdk/core/color";
import { describe, expect, it } from "vitest";
import type { Theme } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { paintColor, weakRoles } from "./contrast";

const themes = recordedThemes as Theme[];
const colorsOf = (name: string) => themes.find((theme) => theme.name === name)!.colors;

describe("the contrast of a theme", () => {
  it("is measured on mixes as the browser makes them", () => {
    const colors = { ...colorsOf("nord"), background: "#000000", text: "#ffffff" };
    // Half of the lightness of white in Oklab, which is what color-mix(in oklab, ...) gives.
    expect(formatColor(paintColor(["text", 50, "background"], colors), "hex")).toBe("#636363");
  });

  it("is told for each role where it's the lowest", () => {
    const colors = { ...colorsOf("catppuccin-mocha"), fg_muted: "#555577" };
    const weak = weakRoles(colors).find(({ role }) => role === "fg_muted")!;
    expect(weak).toMatchObject({ on: "a row under the mouse", least: 4.5 });
    expect(weak.contrast).toBeLessThan(2.5);
  });

  it("needs 3 for a border that says something, and 4.5 for text", () => {
    const least = (role: string) => weakRoles(colorsOf("solarized-light")).find((weak) => weak.role === role)?.least;
    expect(least("border_focused")).toBe(3);
    expect(least("text")).toBe(4.5);
  });

  it.each(themes.map(({ title, colors }) => [title, colors] as const))("%s: a color that is offered does", (_title, colors) => {
    for (const { role, better } of weakRoles(colors)) {
      expect(better, role).toMatch(/^#[\da-f]{6}$/);
      const next = weakRoles({ ...colors, [role]: better! }).map((weak) => weak.role);
      expect(next, role).not.toContain(role);
    }
  });

  it("offers a color that is near the one there is", () => {
    const { better } = weakRoles(colorsOf("gruvbox-light")).find(({ role }) => role === "accent_primary")!;
    expect(better).toBe("#006374");
  });

  it("offers nothing when one surface is light and another one dark", () => {
    const colors = { ...colorsOf("nord"), background: "#000000", bg_inset: "#ffffff", text: "#808080" };
    expect(weakRoles(colors).find(({ role }) => role === "text")?.better).toBeNull();
  });
});
