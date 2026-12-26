import type { Colors, Theme } from "../core/core";

const BLACK = "#000000";
const WHITE = "#ffffff";

/** WCAG's relative luminance of `#rrggbb`. */
function luminance(hex: string): number {
  const channel = (from: number) => {
    const value = parseInt(hex.slice(from, from + 2), 16) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5);
}

/** WCAG's contrast between two colors, from 1 to 21. */
export function contrast(a: string, b: string): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (light + 0.05) / (dark + 0.05);
}

const better = (fill: string, a: string, b: string) => (contrast(a, fill) >= contrast(b, fill) ? a : b);

/**
 * The color of text on something filled: whichever of the theme's background and text reads
 * better there, or black or white when neither reaches a contrast of 4.5.
 */
export function textOn(fill: string, colors: Colors): string {
  const own = better(fill, colors.background, colors.text);
  return contrast(own, fill) >= 4.5 ? own : better(fill, BLACK, WHITE);
}

/** The roles that fill buttons, tabs and answers. */
export const FILLS = ["accent_primary", "accent_secondary", "status_done", "status_info", "warning", "error"] as const;

/**
 * A theme as CSS variables: each role under osi's name for it (`--c-accent-primary`), and the text
 * color for each fill (`--c-on-accent-primary`). styles.css makes everything else from these.
 */
export function themeVars(theme: Theme): Record<`--c-${string}`, string> {
  const roles = Object.entries(theme.colors).map(([role, color]) => [`--c-${role.replaceAll("_", "-")}`, color]);
  const fills = FILLS.map((role) => [`--c-on-${role.replaceAll("_", "-")}`, textOn(theme.colors[role], theme.colors)]);
  return Object.fromEntries([...roles, ...fills]) as Record<`--c-${string}`, string>;
}

/** Gives the whole page the theme's colors. */
export function applyTheme(theme: Theme, root: HTMLElement = document.documentElement) {
  for (const [name, color] of Object.entries(themeVars(theme))) root.style.setProperty(name, color);
  root.style.colorScheme = theme.dark ? "dark" : "light";
}
