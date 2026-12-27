import { describe, expect, it } from "vitest";
import type { Theme } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { firstSettings } from "../core/stand-in-core";
import { nextTheme, themeInUse, withFollowSystem, withTheme, withThemeInstead } from "./choose-theme";

const themes = recordedThemes as Theme[];
const theme = (name: string) => themes.find((theme) => theme.name === name)!;
const following = { ...firstSettings, follow_system: true };

describe("choosing a theme", () => {
  it("changes the one theme, whatever the system's appearance", () => {
    const settings = withTheme(firstSettings, theme("gruvbox-light"));
    expect(themeInUse(settings, true)).toBe("gruvbox-light");
    expect(themeInUse(settings, false)).toBe("gruvbox-light");
  });

  it("changes the theme for its own appearance while the system is followed", () => {
    const settings = withTheme(withTheme(following, theme("gruvbox-light")), theme("nord"));
    expect(themeInUse(settings, true)).toBe("nord");
    expect(themeInUse(settings, false)).toBe("gruvbox-light");
  });
});

describe("following the system", () => {
  it("starts with the chosen theme for its appearance", () => {
    const settings = withFollowSystem({ ...firstSettings, theme: "nord" }, true, themes, true);
    expect(settings).toMatchObject({ follow_system: true, dark_theme: "nord", light_theme: "catppuccin-latte" });
  });

  it("ends with the theme that is in use", () => {
    expect(withFollowSystem(following, false, themes, false)).toMatchObject({ follow_system: false, theme: "catppuccin-latte" });
  });
});

describe("a theme that gets another name, or is deleted", () => {
  it("has the other one in its place wherever it was chosen", () => {
    const settings = { ...following, theme: "ink", dark_theme: "ink" };
    expect(withThemeInstead(settings, "ink", "nord")).toEqual({ ...following, theme: "nord", dark_theme: "nord" });
    expect(withThemeInstead(settings, "paper", "nord")).toEqual(settings);
  });
});

describe("the next theme", () => {
  it("goes through all of them, and starts again", () => {
    let settings = firstSettings;
    const seen = new Set<string>();
    for (let i = 0; i < themes.length; i++) {
      settings = withTheme(settings, nextTheme(themes, settings, true)!);
      seen.add(settings.theme);
    }
    expect(seen.size).toBe(themes.length);
    expect(settings.theme).toBe(firstSettings.theme);
  });

  it("stays with the system's appearance while it is followed", () => {
    expect(nextTheme(themes, following, false)?.name).toBe("solarized-light");
  });
});
